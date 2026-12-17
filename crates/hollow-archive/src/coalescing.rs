//! Packet coalescing (RSC on network adapters, URO for UDP) can make pktmon
//! drop game packets before any component hands them to us, which stalls a
//! capture behind a packet that never arrives (issue #3; Irminsul #163 found
//! the same with RSC). These helpers turn both off for one capture and put
//! back exactly what was on before. They need administrator rights, which the
//! app already has for pktmon.

use serde::{Deserialize, Serialize};

/// What was on before we turned it off, so it can be restored as it was.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// Adapters whose RSC we turned off: (name, IPv4 was on, IPv6 was on).
    pub rsc: Vec<(String, bool, bool)>,
    /// Whether UDP receive offload was enabled.
    pub uro: bool,
}

/// The current state, for the capture log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    pub rsc: Vec<(String, bool, bool)>,
    /// `None` when Windows doesn't report it.
    pub uro: Option<bool>,
}

impl State {
    pub fn describe(&self) -> String {
        let on: Vec<String> = self
            .rsc
            .iter()
            .filter(|(_, v4, v6)| *v4 || *v6)
            .map(|(name, v4, v6)| {
                let which = match (v4, v6) {
                    (true, true) => "IPv4, IPv6",
                    (true, false) => "IPv4",
                    _ => "IPv6",
                };
                format!("{name} ({which})")
            })
            .collect();
        let rsc = if on.is_empty() {
            "off on every adapter".to_string()
        } else {
            format!("on for {}", on.join(", "))
        };
        let uro = match self.uro {
            Some(true) => "on",
            Some(false) => "off",
            None => "unknown",
        };
        format!("packet coalescing: RSC {rsc}; UDP receive offload {uro}")
    }
}

/// Parse `Get-NetAdapterRsc` rows printed as `name|IPv4Enabled|IPv6Enabled`.
fn parse_rsc(out: &str) -> Vec<(String, bool, bool)> {
    out.lines()
        .filter_map(|line| {
            let mut parts = line.trim().rsplitn(3, '|');
            let v6 = parts.next()?.trim().eq_ignore_ascii_case("true");
            let v4 = parts.next()?.trim().eq_ignore_ascii_case("true");
            let name = parts.next()?.trim();
            (!name.is_empty()).then(|| (name.to_string(), v4, v6))
        })
        .collect()
}

/// Find the receive offload line in `netsh int udp show global`
/// ("Uro : enabled", or "Receive Offload State : enabled" on some builds).
fn parse_uro(out: &str) -> Option<bool> {
    out.lines()
        .map(|l| l.trim().to_ascii_lowercase())
        .find(|l| l.starts_with("uro ") || l.starts_with("uro:") || l.contains("receive offload"))
        .map(|l| l.ends_with("enabled"))
}

/// Quote for a single-quoted PowerShell string.
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

#[cfg(windows)]
mod sys {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use anyhow::{bail, Context, Result};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub fn powershell(script: &str) -> Result<String> {
        let out = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .context("running PowerShell")?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn netsh(args: &[&str]) -> Result<String> {
        let out = Command::new("netsh.exe")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .context("running netsh")?;
        if !out.status.success() {
            bail!(
                "netsh {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stdout).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

#[cfg(windows)]
pub fn query() -> anyhow::Result<State> {
    let rsc = sys::powershell(
        "Get-NetAdapterRsc -ErrorAction SilentlyContinue | ForEach-Object { \"$($_.Name)|$($_.IPv4Enabled)|$($_.IPv6Enabled)\" }",
    )?;
    let uro = sys::netsh(&["int", "udp", "show", "global"]).ok();
    Ok(State {
        rsc: parse_rsc(&rsc),
        uro: uro.as_deref().and_then(parse_uro),
    })
}

/// Turn RSC off on every adapter that has it on, and UDP receive offload off.
/// Returns what to restore. The network drops for a moment while adapters reset.
#[cfg(windows)]
pub fn disable() -> anyhow::Result<Saved> {
    let state = query()?;
    let mut saved = Saved::default();
    let result = (|| -> anyhow::Result<()> {
        for (name, v4, v6) in state.rsc.into_iter().filter(|(_, v4, v6)| *v4 || *v6) {
            sys::powershell(&format!(
                "Disable-NetAdapterRsc -Name {} -Confirm:$false",
                ps_quote(&name)
            ))?;
            saved.rsc.push((name, v4, v6));
        }
        if state.uro == Some(true) {
            sys::netsh(&["int", "udp", "set", "global", "uro=disabled"])?;
            saved.uro = true;
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(saved),
        Err(e) => {
            // Don't leave half of it off.
            let _ = restore(&saved);
            Err(e)
        }
    }
}

/// Put back what [`disable`] turned off.
#[cfg(windows)]
pub fn restore(saved: &Saved) -> anyhow::Result<()> {
    let mut errors = Vec::new();
    for (name, v4, v6) in &saved.rsc {
        let which = match (v4, v6) {
            (true, false) => " -IPv4",
            (false, true) => " -IPv6",
            _ => "",
        };
        if let Err(e) = sys::powershell(&format!(
            "Enable-NetAdapterRsc -Name {}{which} -Confirm:$false",
            ps_quote(name)
        )) {
            errors.push(format!("{name}: {e}"));
        }
    }
    if saved.uro {
        if let Err(e) = sys::netsh(&["int", "udp", "set", "global", "uro=enabled"]) {
            errors.push(e.to_string());
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        anyhow::bail!("{}", errors.join("; "))
    }
}

#[cfg(not(windows))]
pub fn query() -> anyhow::Result<State> {
    anyhow::bail!("packet coalescing settings are Windows-only")
}

#[cfg(not(windows))]
pub fn disable() -> anyhow::Result<Saved> {
    anyhow::bail!("packet coalescing settings are Windows-only")
}

#[cfg(not(windows))]
pub fn restore(_saved: &Saved) -> anyhow::Result<()> {
    anyhow::bail!("packet coalescing settings are Windows-only")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsc_rows() {
        let out = "Ethernet|True|True\r\nWi-Fi 2|True|False\r\nOdd|Name|False|False\r\n\r\n";
        assert_eq!(
            parse_rsc(out),
            vec![
                ("Ethernet".into(), true, true),
                ("Wi-Fi 2".into(), true, false),
                ("Odd|Name".into(), false, false),
            ]
        );
    }

    #[test]
    fn uro_line() {
        let on = "UDP Global Parameters\r\n----\r\nUro                       : enabled\r\nReceive Offload State     : enabled\r\n";
        assert_eq!(parse_uro(on), Some(true));
        assert_eq!(parse_uro("Receive Offload State : disabled"), Some(false));
        assert_eq!(parse_uro("Uro : disabled\r\nUso : enabled"), Some(false));
        assert_eq!(parse_uro("nothing here"), None);
    }

    #[test]
    fn quoting() {
        assert_eq!(ps_quote("Bob's NIC"), "'Bob''s NIC'");
    }

    #[test]
    fn describe_state() {
        let s = State {
            rsc: vec![("Ethernet".into(), true, true), ("VPN".into(), false, false)],
            uro: Some(false),
        };
        assert_eq!(
            s.describe(),
            "packet coalescing: RSC on for Ethernet (IPv4, IPv6); UDP receive offload off"
        );
        assert_eq!(
            State::default().describe(),
            "packet coalescing: RSC off on every adapter; UDP receive offload unknown"
        );
    }
}
