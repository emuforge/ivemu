<p align="center">
  <img src="assets/logo/ivemu-text.svg" alt="ivemu" width="420">
</p>

An Intellivision emulator in Rust, written from scratch as part of
[emuforge](https://emuforge.org), with its own EXEC and GROM replacements.
**It needs no file but the game:** the console's own Executive ROM and Graphics
ROM are ivemu's own.

`docs/status.md` says what works today, and `ROADMAP.md` says what comes next.

- **Documentation:** <https://emuforge.org/emulators/ivemu/docs/>
- **What games do on it:** <https://emuforge.org/emulators/ivemu/compatibility/>
- **All-in-one app:** [emuforge](https://emuforge.org/frontend/) runs ivemu and every other emuforge core on Linux, macOS, Windows, Android, and iOS.
- **Self-hosted library:** [emuserver](https://emuforge.org/server/) serves your games in any browser, streams from your server, and syncs saves with the emuforge app.
- **In the browser:** [wasmemu](https://emuforge.org/web/) embeds the ivemu WebAssembly core on websites and web apps via hosted `stable` and `nightly` channels.
- **To help,** with an agent or without, start from the
  [harness](https://github.com/emuforge/harness).

ivemu builds on public hardware documentation and research, which `ATTRIBUTION.md`
credits. You need your own games. None are here, and please do not ask for any.

MPL-2.0 (`COPYING`).
