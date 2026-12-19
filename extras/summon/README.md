# driftwm-summon (Rust)

A drop-in port of `extras/scripts/driftwm-summon`: same command line
(`driftwm-summon [--home X Y] APP_ID [COMMAND...]`), same config, but one process
and one IPC connection per toggle instead of Python plus a `driftwm msg` process per call.

Differences from the script:

- A parked window is pinned far off-screen instead of left at `--home` on the canvas, so it
  can't be seen or clicked and doesn't stretch the overview. `--home` is accepted and ignored.
- Each output remembers where you left the window; it is summoned to the output the pointer is on.
- At zoom != 1 the window lands where it was, not shifted by `size * (1 - zoom) / 2`.
- With `msg pin --output` (the `feat/pin-output` patch) the pin lands on the named output;
  without it the field is ignored.

Build: `cargo build --release` in this directory; put `target/release/driftwm-summon` on `PATH`.
