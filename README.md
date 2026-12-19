# Hollow Archive

Exports your Zenless Zone Zero Agents, W-Engines, Drive Discs and material
counts by watching the game's own login traffic. No game files are touched and
nothing is injected into the game. It's an unofficial fan project, not
affiliated with or endorsed by HoYoverse, so use it at your own discretion.

**What to do with the export:**

- **[Drive Disc Triage](https://kayco.app/zzz/disc-triage)** on kayco.app sorts
  every disc you own into *lock* or *discard*, checked against every agent on
  your roster. One click from the app: **Triage discs on kayco.app**.
- **[Build Rater](https://kayco.app/zzz/build-rater)** on kayco.app scores the
  Drive Discs each agent is wearing out of 100 and points to better ones you
  own. One click from the app: **Rate builds on kayco.app**.
- **[Zenless Optimizer](https://zzz.frzyc.com/)** builds optimal disc loadouts
  per agent.
- The rest of [kayco.app's ZZZ tools](https://kayco.app/) (Area Patrol
  Recommender, Drive Disc Stat Guide, roster tracker) read the same file.

kayco.app is made by the same developer as Hollow Archive, which is why it has
its own buttons. **Copy to clipboard** and **Save JSON file** work for any tool
that reads the export.

Protocol handling is a Rust port of
[AleXu224/zzz_packet_capture](https://github.com/AleXu224/zzz_packet_capture) (MIT),
whose `datamine.json` / `nap.json` we also consume. App shell modelled on
[konkers/irminsul](https://github.com/konkers/irminsul).

## Use

1. Run `hollow-archive.exe` (it asks for administrator rights — packet capture needs them).
2. Pick your region, press **Start capture**.
3. Launch Zenless Zone Zero and log in. If the game is already open, log out to
   the title screen and back in.
4. When the status reads **DONE**, either:
   - press **Triage discs on kayco.app**: it copies the export and opens
     [Drive Disc Triage](https://kayco.app/zzz/disc-triage), where
     **Paste from clipboard** imports it;
   - press **Rate builds on kayco.app**, which does the same for the
     [Build Rater](https://kayco.app/zzz/build-rater); or
   - press **Copy to clipboard** (or **Save JSON file**) and paste into
     Zenless Optimizer's import.

If it never reaches **DONE**, see [Troubleshooting](#troubleshooting).

Material counts are in the export's `materials` object, shaped as in the GOOD
format: `{"BasicBurnChip": 3, "Denny": 4000000}`. It covers agent and W-Engine
upgrade materials and Dennies, not the rest of the item inventory; turn it off
under the export filters.

The export goes by clipboard or file only. Nothing is uploaded by this app, and
kayco.app processes it in your browser.

Windows 10/11 only. Uses the built-in `pktmon` driver, so no Npcap install.
Data files (packet schema, ID→name tables) update in-app when a new game version
ships upstream; the footer shows an **Update** button when one is available.

The app checks GitHub releases on launch and offers a one-click update in the
footer (restart to finish).

The hero art (`crates/hollow-archive/assets/hero.png`) is the in-game Inter-Knot
post "A new Hollow on Fourteenth Street" (© HoYoverse), used as a fan-project
backdrop; if you remove the file the app draws a plain backdrop instead.

## Troubleshooting

### The capture stalls after "session key derived"

The log shows **session key derived**, then only **still waiting for …** lines,
and the status never reaches **DONE**. The app sees the login but Windows'
packet monitor is dropping the large inventory packets. The usual cause is your
network adapter's packet coalescing: Receive Segment Coalescing (RSC) and UDP
receive offload (URO) merge packets before `pktmon` can see them. Whether it's
on depends on your adapter and driver.

**In the app (v3.3.6 and later):** when a capture stalls, the capture panel
shows **Retry with packet coalescing off**. Press it, then log out of the game
to the title screen and back in. It turns RSC and URO off for that one capture
and turns them back on, exactly as they were, when the capture ends or the app
closes. Your connection drops for a moment while it switches. You can also start
a capture this way from the bug icon on the **Capture Log**: **Capture with
packet coalescing off**.

**By hand**, if the button doesn't help or you'd rather do it yourself. In an
administrator PowerShell, see which adapters have RSC on:

```powershell
Get-NetAdapterRsc
netsh int udp show global
```

Turn it off for the adapter you play on (use its `Name` from the first command,
for example `Ethernet` or `Wi-Fi`):

```powershell
Disable-NetAdapterRsc -Name 'Ethernet'
netsh int udp set global uro=disabled
```

Capture again. To put both back afterwards:

```powershell
Enable-NetAdapterRsc -Name 'Ethernet'
netsh int udp set global uro=enabled
```

RSC is the one that matters most. In
[#3](https://github.com/davezli/hollow-archive/issues/3), turning off URO alone
wasn't enough and turning off RSC fixed it.

### "game opened another connection"

This is informational. The game sometimes opens a second connection during
login, and Hollow Archive tracks each one separately. No action needed.

### The kayco.app buttons open File Explorer

Versions before 3.3.7 opened the page through `explorer.exe`, and recent
Windows 11 builds open a File Explorer window for that instead. Update the app.
The export is already copied either way, so you can also open
[Drive Disc Triage](https://kayco.app/zzz/disc-triage) or the
[Build Rater](https://kayco.app/zzz/build-rater) yourself and press
**Paste from clipboard**.

### Reporting a capture problem

Open the **Capture Log**, press the bug icon, turn on **Verbose log**, and
capture again. Then press **Copy log** (or **Save log**) and paste the result
into a [GitHub issue](https://github.com/davezli/hollow-archive/issues). Say
whether you're on Ethernet or Wi-Fi and whether a capture has ever worked for
you. The copied log leaves out your Windows user name, home folder and IP
addresses, and never contains your login or game data. Don't attach files from
the `captures` folder: those recordings include your login token.

## Release

Tag `vX.Y.Z` (matching the workspace version in `Cargo.toml`) and push it; the
`release` workflow builds the Windows exe, zips it, and publishes a GitHub
release that the in-app updater picks up.

## Develop

Everything below the capture driver is deterministic and runs offline against a
recording, so you only need the game once per game version:

```
# record once (elevated shell)
pktmon filter add zzz -t UDP -p 20501
pktmon start --capture --pkt-size 0 --file-name zzz-login.etl
#   ... launch the game, log in, reach the main menu ...
pktmon stop
pktmon pcapng zzz-login.etl -o zzz-login.pcapng

# then, forever after
cargo run -p hollow-archive -- --headless --region America --fixture zzz-login.pcapng -o out.json
cargo run -p hollow-archive -- --fixture zzz-login.pcapng          # same, in the GUI
cargo test --workspace                                              # drop the pcapng in crates/hollow-proto/tests/fixtures/ to enable replay tests
```

### Npcap fallback

`cargo build -p hollow-archive --features pcap` adds an Npcap backend (`--capture-backend pcap`,
or the Backend row in capture settings). Building it needs the
[Npcap SDK](https://npcap.com/#download): set `LIB=<sdk>\Libd` first. Running it needs Npcap installed.

See `specs/` for the design, protocol notes and test plan.
