# AGENTS.md

audient-desk is a Linux driver daemon and mixer for the Audient iD14 MKII USB
audio interface: Rust, iced, one binary.
Start with `README.md`; details live in `docs/`.

## Hard rules for the real card

Nobody is near the card to replug it, and a replug is the only cure for a
hung card. A USB reset after a hang takes it off the bus and ends the sound.

1. Send only requests from the safe list in `docs/protocol-id14mk2.md` §3,
   with exactly the listed wLength, through the DFU interface (class `0xfe`,
   interface 4). The transport enforces the list; never bypass it.
2. Write only codes the profile marks `verified`, and only values inside the
   profile's range. A code is `verified` by a test on the card or by proof
   from the firmware and app code (method `firmware`, `docs/profiles.md` §2).
3. In your own tests and `lab` runs on the card, never: a USB reset, a port
   power cycle, unbinding or detaching a driver, a USB autosuspend change, DFU
   or any firmware request, `0x3e` CS `0xff`, `0x36` CS `0x18`, a change of
   sample rate, clock source or optical mode. The firmware updater is tested
   on the simulated card only. This rule governs what an agent does to the
   card, not what the product is built to do: the daemon's guarded write of
   the clock selector `0x28` (only Internal or Optical, under the
   preconditions of protocol §6) is allowed. An agent does not trigger that
   write on the card; the clock-switch test needs the owner at the card
   (protocol §15).
4. On the first timeout, stop all requests to the card for the session and
   write what was sent into protocol §13, "Timeouts on the card".
5. One process talks to the card at a time: stop the daemon before `lab`.

Hardware tests are opt-in by an environment variable. The owner may be
listening: leave alone speaker and headphone volume, DIM, CUT, ALT, mono, the
output routing and every mix an output plays. Test through the closed loop
(spec §9, protocol §13) and restore every register you changed.

The card's routing, matrix and bus masters read back what the host last
wrote, not what is audible (protocol §4).

`refs/` is local only: never commit or publish it. Docs and comments state
the fact and its kind of source (protocol, "How each statement is known").

## Where to look

- What the product does → `docs/spec.md`
- iD14 MKII protocol, safe list, hardware status of each code →
  `docs/protocol-id14mk2.md`
- Profile schema; the iD14 MKII profile → `docs/profiles.md`
- Window mockup → the claude.ai artifact
  https://claude.ai/artifact/NFJXfmSyy2eZpbk8rTrUjs (pages Main, Main900,
  Matrix, Inputs, Device, Menus, OutputSource, ChangedOutside, Error,
  ErrorStates, FirstRun1–4, Tray). It is the only mockup: the repo holds no
  mockup files.

## How to work

- Everything in the repo is English: code, UI strings, logs, commits, docs.
  Comments explain why.
- Conventional commits, one logical change each, each one builds and passes.
- A hardware result goes into its protocol table and the profile's `verified`
  in the same commit as the test.
- Statements marked **assumption** are not settled: when one proves wrong, fix
  the doc in the same commit as the code and say why in the message.
- Docs describe what the product does now: no history, no deferred features.
- A `§` citation names its document (`spec §6.2`, `protocol §11`,
  `profiles §2`); `tests/docs.rs` checks that each one resolves.
- The dependency rule (spec §5.3): the frontends (`cli`, `ui`, `tray`) use
  `ipc`, `desk` and `profile`, never `daemon`, `device`, `transport`,
  `firmware` or `sim`; the daemon uses no frontend; `desk` knows nothing of
  the transport; every request to a card goes through `transport::Link`.
- Run the tests of what you touched while working; `just check` before a
  commit.
- Work against the simulated card: `AUDIENT_DESK_SIM=1` for the daemon, the
  window and the CLI. `cargo run --example shot -- out.png <page>` renders
  the window headless.
- The project builds with plain cargo on any distro (`README.md`); Nix is
  one way to build and deploy, not a requirement. Keep it that way: nothing
  in the code may require Nix. On NixOS, work inside `nix develop`.
