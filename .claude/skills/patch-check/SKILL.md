---
name: patch-check
description: Verify Hollow Archive still decodes inventory correctly after a Zenless Zone Zero patch or an upstream data-file update, including lock and discard values. Use after a game update, when new data files appear, or when someone reports wrong or missing export values or a capture that never finishes.
---

# Patch check

Work through the steps in order and stop to report if one fails. Lock and
discard are inferred from the data (`FlagFields` in
`crates/hollow-proto/src/decode.rs`), so they can go wrong without any error in
the app. Only an in-game comparison confirms them.

## Rules

- Recordings contain the user's login token and inventory. Keep them in
  `Documents\Hollow Archive\captures` (next to the JSON exports, outside the
  repo), never commit them, and never attach them to an issue.
- Never overwrite an existing recording.
- Ask before committing, pushing, releasing, or posting anything.
- Never relax a check to make it pass.

## 1. Versions

- Built in: `crates/hollow-proto/data/manifest.json`.
- Downloaded: `$env:LOCALAPPDATA\hollow-archive\data\manifest.json`.
- Upstream: `https://raw.githubusercontent.com/AleXu224/zzz_packet_capture/master/assets/manifest.json`.

If upstream is older than the game, stop: decoding waits on upstream's new files.

If upstream is newer than the downloaded copy, install it. This runs the app's
own downloader and replaces the files in the user's cache:

```powershell
cargo test -p hollow-archive install_from_upstream -- --ignored
```

The app uses the downloaded files only when they're newer than the built-in
ones. In the commands below, `<data dir>` is that cache folder in that case;
otherwise leave the argument off.

## 2. Recording

Reuse a recording only if it was made on this game version and the user knows of
no game update since. Otherwise record a new login. The user has to be there:

1. Confirm the game and Hollow Archive are both closed. A running app also
   blocks the build.
2. `cargo build --release -p hollow-archive`
3. Start it with recording on, and tell the user to accept the administrator
   prompt:

```powershell
$dir = Join-Path ([Environment]::GetFolderPath('MyDocuments')) 'Hollow Archive\captures'
New-Item -ItemType Directory -Force $dir | Out-Null
$out = Join-Path $dir 'zzz-login-<version>.pcapng'
if (Test-Path $out) { throw "recording already exists: $out" }
Start-Process -FilePath "$PWD\target\release\hollow-archive.exe" -Verb RunAs -ArgumentList '--autostart','--region','<region>','--record',"`"$out`""
```

   The app doesn't create the folder for `--record`, and the inner quotes keep
   the space in the path from splitting the argument.

4. Ask the user to open the game and log in, then wait for their reply. Don't
   poll. Tell them not to accept an app update, which would replace this build.
5. The capture stops by itself once all three inventories arrive. If it doesn't,
   the user must press Stop **before** closing the app, or nothing is saved.

Use the GUI here: headless mode writes the recording only after a capture ends
by itself.

## 3. Check

```powershell
cargo run --release -p hollow-proto --example patch_check -- <recording> <region> <data dir>
```

Exit code 0 means every automated check passed. For each failure:

| Failure | Where to look |
|---|---|
| session key not derived | Wrong region, or the recording missed the login. Otherwise the true key may be outside `BRUTE_FORCE_WINDOW_SECS` (`crypto/constants.rs`): test a wider window locally and see which offset works. The RSA key or game port may also have changed. |
| decode warnings after the session starts | Likely a wrong session key, or datamine and nap files from a different build. |
| inventory incomplete | Compare command IDs and field numbers in `datamine.json` with upstream. |
| material layout is `None`, or materials missing, repeated or late | `MaterialFields::from_schema` in `decode.rs` finds the item response by shape. Compare that message in the new `nap.json` with the last version's. If it now arrives after the other three inventories, `Accumulator::complete` has to wait for it. |
| upgrade materials missing from materials.json | Add each new ID's English name to `crates/hollow-proto/data/materials.json`. kayco's `data/zzz-materials.json` gets them in its patch bake. |
| flag layout or lock undetermined | The assumptions in `FlagFields` or `lock_field` may no longer hold. Compare the bool fields in `nap.json` and the printed candidate counts. "Undetermined" is also expected when the account has no locked levelled item in that list, so ask the user. |
| items have no name | `nanoka.json` is behind. Unnamed agents and W-Engines are dropped from the export. |
| unknown disc stats | Add the new ID to `stat_key` in `export.rs`. |

Also point out lock or discard totals that differ sharply from the last check,
and any discard that is locked or equipped.

## 4. In-game comparison

Ask the user to compare the printed material counts too. They are as of the
recording, so anything spent or earned since will differ.

Give the user the sample items the tool printed, in plain words with in-game
names, and ask them to check each one's lock or discard state and the total
discard count. Wait for the answer. A sample that doesn't match is a failure
even when step 3 passed. If a group printed "(none)", say it wasn't checked.

## 5. Updating the built-in files (only if asked)

Copy `datamine.json`, `nap.json` and `manifest.json` from the checked cache into
`crates/hollow-proto/data/`, then run
`python scripts/update-gamedata.py <version>` for `nanoka.json`. These tests pin
values from the old version and need new ones:

- `vendored_is_sane` (`proto/datamine.rs`)
- `vendored_flag_fields` (`decode.rs`)
- `vendored_lookups` (`gamedata.rs`)
- `vendored_loads` (`crates/hollow-archive/src/datafiles.rs`)

`tests/replay.rs` replays every local recording in `tests/fixtures/` with the
built-in files. Move old-version recordings out of that folder and copy the new
one in as `<version>-<region>-<description>.pcapng` (gitignored). An old
`.expect.json` doesn't apply to a new recording.

Run `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test --workspace`.

## 6. Report

Say which version and recording were checked, the key offset, item counts, what
passed or failed, what the user confirmed in-game, and what wasn't checked.
