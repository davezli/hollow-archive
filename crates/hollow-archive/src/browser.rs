//! Opening a web page from an elevated process.
//!
//! The app runs as administrator (pktmon needs it), so a browser launched
//! straight from here would run elevated too. Instead the URL goes to the
//! desktop shell that is already running as the signed-in user, through its
//! automation object (`IShellDispatch2::ShellExecute` on the desktop's folder
//! view). The shell opens the page in the default browser with the user's
//! normal rights, and the user sees no prompt.
//!
//! This used to run `explorer.exe <url>`. That isn't a documented way to open
//! a URL, and recent Windows 11 builds (seen on 26H2) open a File Explorer
//! window instead of the page.
//!
//! When the app isn't elevated (`--no-admin`, Npcap), plain `ShellExecuteW`
//! already opens the browser with normal rights, so it is used directly.

#[cfg(windows)]
pub fn open(url: &str) -> std::io::Result<()> {
    if crate::admin::is_elevated() {
        via_desktop_shell(url)
    } else {
        shell_execute(url)
    }
}

#[cfg(not(windows))]
pub fn open(_url: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "Windows only"))
}

/// Open the URL with the shell's default handler, as the current user.
#[cfg(windows)]
fn shell_execute(url: &str) -> std::io::Result<()> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let url = HSTRING::from(url);
    let code = unsafe { ShellExecuteW(None, w!("open"), &url, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    // ShellExecuteW reports success as a value above 32.
    let code = code.0 as usize;
    if code > 32 {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("ShellExecute failed ({code})")))
    }
}

/// Ask the running desktop shell to open the URL. COM runs on a thread of its
/// own so it can't clash with the apartment the UI thread already set up, and
/// the click gives up after a few seconds if the shell doesn't answer.
#[cfg(windows)]
fn via_desktop_shell(url: &str) -> std::io::Result<()> {
    use std::sync::mpsc;
    use std::time::Duration;

    let url = url.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name("open-browser".into()).spawn(move || {
        let _ = tx.send(desktop_shell_execute(&url).map_err(|e| e.message()));
    })?;
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(msg)) => Err(std::io::Error::other(format!("desktop shell: {msg}"))),
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "desktop shell did not answer",
        )),
    }
}

/// The documented way to start something unelevated from an elevated process:
/// find the desktop window through `ShellWindows`, get its folder view, and
/// call `ShellExecute` on the shell object behind it. The call runs inside
/// explorer, as the signed-in user.
#[cfg(windows)]
fn desktop_shell_execute(url: &str) -> windows::core::Result<()> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
    // Every COM object is released inside `ask_desktop`, before CoUninitialize.
    let result = unsafe { ask_desktop(url) };
    unsafe { CoUninitialize() };
    result
}

#[cfg(windows)]
unsafe fn ask_desktop(url: &str) -> windows::core::Result<()> {
    use std::mem::ManuallyDrop;

    use windows::core::{Interface, BSTR};
    use windows::Win32::System::Com::{CoCreateInstance, IDispatch, IServiceProvider, CLSCTX_LOCAL_SERVER};
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4};
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser, ShellWindows,
        CSIDL_DESKTOP, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH,
    };

    // Plain integers in these VARIANTs own nothing, so nothing needs clearing.
    let desktop = VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_I4,
                Anonymous: VARIANT_0_0_0 {
                    lVal: CSIDL_DESKTOP as i32,
                },
                ..Default::default()
            }),
        },
    };
    let empty = VARIANT::default();

    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let mut hwnd = 0i32;
        let window = windows.FindWindowSW(&desktop, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        let browser: IShellBrowser = window.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
        // Ask for IDispatch first, as the documented sample does, then narrow it.
        let view: IDispatch = browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
        let view: IShellFolderViewDual = view.cast()?;
        let shell: IShellDispatch2 = view.Application()?.cast()?;
        shell.ShellExecute(&BSTR::from(url), &empty, &empty, &empty, &empty)
    }
}
