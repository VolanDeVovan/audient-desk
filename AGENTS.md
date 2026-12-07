# AGENTS.md

audient-desk: a userspace Linux driver and mixer for the Audient iD14 MKII,
in Rust with iced, one binary. Start with `README.md`.

## Where to look

- What the product does, code layout → `docs/spec.md`
- The card's protocol, safe list, status of each code →
  `docs/protocol-id14mk2.md`
- Profile schema and the iD14 MKII profile → `docs/profiles.md`
- Window mockup → https://claude.ai/artifact/NFJXfmSyy2eZpbk8rTrUjs (the
  only mockup; the repo holds none)

## Hard rules for the real card

Nobody is near the card to replug it, and a replug is the only cure for a
hung card.

1. Send only requests from the safe list (protocol §3), with exactly the
   listed wLength, through `transport::Link`. Never bypass it.
2. Write only codes the profile marks `verified`, only inside their range
   (profiles §2).
3. Never: a USB reset, a port power cycle, unbinding or detaching a driver,
   an autosuspend change, DFU or any firmware request, `0x3e` CS `0xff`,
   `0x36` CS `0x18`, a change of sample rate, clock source or optical mode.
   The firmware updater and the clock switch are tested on the simulated
   card only; the clock switch on the card needs the owner (protocol §15).
4. On the first timeout, stop all requests for the session and record what
   was sent in protocol §13, "Timeouts on the card".
5. One process talks to the card: stop the daemon before `lab`.
6. Hardware tests are opt-in by an environment variable. Leave alone speaker
   and headphone volume, DIM, CUT, ALT, mono, the output routing and every
   mix an output plays. Test through the closed loop (spec §9, protocol §13)
   and restore every register you changed.

Routing, matrix and bus masters read back what the host last wrote, not what
is audible (protocol §4).

## How to work

- Work against the simulated card: `AUDIENT_DESK_SIM=1`.
  `cargo run --example shot -- out.png <page>` renders the window headless.
- Run the tests of what you touched; `just check` before a commit.
- Conventional commits, one logical change each; each builds and passes.
- Everything is in English. Comments explain why.
- Docs describe what the product does now: no history, no plans. A statement
  says how it is known (protocol, "How each statement is known"). A
  hardware result goes into its protocol table and the profile's `verified`
  in the same commit as the test. When an **assumption** proves wrong, fix
  the doc in the same commit as the code.
- A `§` citation names its document (`spec §6.2`); `tests/docs.rs` checks it.
- Dependencies (spec §5.3): `cli`, `ui`, `tray` use only `ipc`, `desk` and
  `profile`; the daemon uses no frontend; `desk` knows nothing of the
  transport.
- `refs/` is local and never committed.
- Plain cargo must build on any distro; nothing may require Nix. On NixOS,
  work inside `nix develop`.
