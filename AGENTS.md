# Instructions for agents

## What this project is

audient-desk is a Linux driver daemon and mixer for Audient iD USB audio
interfaces, starting with the iD14 MKII: Rust, iced, one binary.

- UI mockup: https://claude.ai/artifact/NFJXfmSyy2eZpbk8rTrUjs

## Assumptions

Everything in the spec is settled except statements marked **assumption**. When
an assumption proves wrong, correct the spec in the same commit as the code
and give the reason in the commit message.

## Hard rules for the hardware

Nobody is near the card to replug it, and replugging is the only cure for a
hung card.

- Send only requests from the safe list in protocol §3, with exactly the
  listed wLength. A request outside it can park the firmware's control thread
  until power is removed. The transport enforces the list.
- Write only codes the device profile marks as verified on real hardware.
  Unverified codes stay in the profile as data and are not sent.
- Never send a USB reset, never detach `snd-usb-audio`, never run a DFU or
  firmware request on the real card.
- After the first timeout, stop all requests to the card.

The card's routing, matrix and bus masters read back what the host last wrote,
not what is audible (protocol §4). Their state is known only to the writer.

## Language

The product and the code are English: identifiers, comments, UI strings,
logs, commit messages. `AGENTS.md` is English.

Comments explain why, not what.

The documents describe what the product does. Keep out of them: deferred
features, lists of things the product does not do, review cross-references,
and history that the current fact makes unnecessary. Open-question lists hold
only what is still open.

## References

`refs/` is gitignored: local reference material, never committed or
published.
