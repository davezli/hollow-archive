# UI

The stated reason for doing this at all instead of just using `zzz_packet_capture`.
"The UI sucks on the other one" is the bar to clear — be specific about what "sucks"
means before redesigning blind; check `zzz_packet_capture`'s actual UI first and note
concretely what's wrong with it (missing progress feedback? confusing capture state?
cluttered layout? no dark mode?) rather than assuming.

## Requirements carried over from irminsul (these already work well there)

- Simple, clean single-window layout — no need to reinvent this shape, egui + a
  narrow fixed-ish window (irminsul ships ~420x640-ish) suits a utility like this.
- Export settings as visible filters (checkboxes + min-level/min-rarity fields),
  not a hidden config file.
- Two export actions: copy to clipboard, save to file.
- Two kayco.app hand-offs, **Triage discs on kayco.app** and **Rate builds on
  kayco.app**: each copies the export, opens the page in the user's default
  browser, and shows "Copied. In the browser, press Paste from clipboard." The
  app runs elevated, so the page is opened by the running desktop shell
  (`IShellDispatch2::ShellExecute`), which starts the browser with the user's
  normal rights and no prompt. Not `explorer.exe <url>`: recent Windows 11
  builds open a File Explorer window for that. If the shell can't be reached,
  the toast gives the address to paste instead.

## Things to actually improve

- **Capture state clarity**: at all times the user should be able to tell, at a
  glance: not capturing / waiting for game handshake / capturing / done, and what's
  been captured so far (counts of Agents/W-Engines/Drive Discs seen). This is the
  single most common complaint pattern in this genre of tool ("is it doing anything?").
- **Errors surfaced in-UI**, not just in logs — e.g. "couldn't find Npcap", "capture
  needs admin", "game not detected" should show as actionable UI messages.
- **First-run flow**: a new user shouldn't need to read a README to get through
  elevation prompt -> launch game -> see data appear. Confirm this path with a
  Windows walkthrough before calling v1 done (see `run` skill for a way to drive
  the built app and check this by hand rather than assuming).

## Capture log and debug menu

The log has to say where a failed capture stopped, since reporters can't
send recordings (those hold their login token).

- While the session is decrypted but inventory is still missing, log every 20 s:
  which inventories are missing, datagrams in and out, messages, undecodable
  messages, KCP gaps, segments waiting on a lost packet, and how many other game
  messages arrived. Log the same summary when a capture stops.
- With pktmon, every network component is read and their copies are merged
  (KCP drops segments it already has). When the capture stops, give each
  component's game-packet counts, including packets pktmon clipped. Clipped
  packets mean the NIC coalesces UDP (URO, Windows 11 24H2+); the merge fills
  those holes from the components above it.
- The summary also counts late messages: whole messages that arrived after a
  later one had already started the stream.
- Debug menu (bug icon on the Capture Log heading): **Verbose log** logs every
  game message's command number and size, never its contents. **Copy log** and
  **Save log** export the log for a bug report, headed by the app version, data
  version, region and backend.
- Every log line is scrubbed when it's logged: the Windows home folder becomes
  `%USERPROFILE%`, the account name becomes `<user>`, and IPv4 addresses become
  `x.x.x.x`. Keys, tokens, uids and packet contents never go in the log.

## Packet coalescing

RSC on a network adapter, and UDP receive offload, can make pktmon drop game
packets before any component hands them over. The capture then stalls behind a
packet that never comes (issue #3; Irminsul #163 found the same with RSC).

- Each capture logs the coalescing state: which adapters have RSC on, and
  whether UDP receive offload is on.
- When 32 or more segments are waiting on a lost packet and inventory is still
  missing, the log warns once and the capture panel shows **Retry with packet
  coalescing off**. The debug menu offers **Capture with packet coalescing off**
  at any time.
- That button stops the capture, turns off RSC on every adapter that had it on
  and UDP receive offload if it was on, then captures again. When that capture
  ends, it turns back on exactly what it turned off.
- What was turned off is kept in settings until it's restored. It's restored
  when the window closes, and on the next launch if the app crashed.

## Visual design reference

User-supplied reference image: ["A new Hollow on Fourteenth Street"](https://static.wikia.nocookie.net/zenless-zone-zero/images/c/c5/Inter-Knot_Post_A_new_Hollow_on_Fourteenth_Street.png) —
an Inter-Knot in-universe news post depicting a Hollow opening over a New Eridu
street. Use this as the app's mood/theme anchor:

- **Palette**: dark teal/cyan-on-near-black, matching the image's night-city grade —
  not a generic egui light/dark default. Accent color pulled from the image's warm
  neon signage (amber/yellow) for primary actions (capture button, export button)
  against the cool background, so calls-to-action pop against the moody backdrop.
- **Mood**: quiet, ominous, liminal — an Inter-Knot field report, not a cheerful
  gacha-tracker vibe. Fits "Hollow Archive" as a name (in-world, this is what an
  Inter-Knot researcher's tool would look like).
- **Application**: use as a splash/header background (faded/darkened behind the
  capture-status panel) rather than tiling it everywhere — it's a scene-setting
  image, not a texture. A cropped/blurred strip behind the title bar is enough;
  don't let it fight with the data tables for attention.
- Respect image licensing: this is a Wikia/community asset tied to ZZZ, not
  redistributable game-original art — treat it as a local dev reference for palette
  and mood, confirm licensing before shipping it as bundled app assets.

## Explicitly deferred

- Animations, mascot art (Bangboo iconography could be a fun v2 touch, not a blocker).
