# This fork

[driftwm](https://github.com/malbiruk/driftwm) plus a handful of patches that upstream has not
taken (yet). It is what one person's desktop runs, kept easy to read and easy to take from.

- **`main`** is upstream's `main` plus every patch below, merged with one merge commit each.
  It is the branch to run.
- **`upstream-main`** is upstream's `main`, exactly, fast-forwarded and nothing else.
- **`feat/<name>`** is one patch each, cut from `upstream-main`, so each is a clean diff against
  upstream: the branch to take if you want one thing and not the rest.
- **Tags** `v<upstream>-dex.<n>` mark a rebuilt `main`.

This fork is based on upstream `949613e9` (v0.23.0 plus 105 commits, 2026-12-17). `upstream-main`
is ahead of that since 2026-12-31 (v0.25.0 and later); the patches are not rebased onto it yet.

## Patches

| Branch | What it adds | Upstream |
|---|---|---|
| `feat/camera-mode` | `toggle-camera-mode`: the pointer is frozen and hidden, its motion pans the viewport with drift. Optional speed-dependent gain, One Euro smoothing and auto zoom. | not proposed |
| `feat/head-look` | `[head_look]`: pan one output's camera from an OpenTrack head-tracking stream, for display glasses. Built on `camera-mode`. | not proposed |
| `feat/nav-zoom` | `[[outputs]] nav_zoom`: the zoom a navigation that resets zoom lands at, per monitor (a high-DPI panel needs a different 100%). | not proposed |
| `feat/pin-output` | `msg pin on --output NAME`: pin a window to a named output, not the first one that shows it. | not proposed |
| `feat/send-cursor-to-named-output` | `send-cursor-to-output <name>`: an output's name as well as a direction. | not proposed |
| `feat/adopt-cmd` | `msg adopt`: move a live window into a stand-in's slot, by id. | not proposed |
| `feat/tablet-keep-aspect` | `keep_aspect` for tablets: limit the pad to the output's aspect ratio. | not proposed |
| `feat/fixed-size-widgets` | A widget whose client declares one size (min = max) gets no resize margin or cursor. | not proposed |
| `feat/window-rule-snap` | Window rule `snap = false`: the window neither snaps to neighbours nor is snapped to. | not proposed |
| `feat/window-rule-resize-on-border` | Window rule `resize_on_border = false`: no invisible resize margin (no edge cursors) for one window; a `resize-window` binding still resizes it. | not proposed |
| `feat/summon-rust` | `extras/summon`: `driftwm-summon` as a Rust binary, a drop-in for the script (one process, per-output spot, parks off-screen). | not proposed |
| `feat/session-management` | `xdg-session-management-v1`: an app that names its windows (Firefox 162+ on a GTK 3 with `xdg-toplevel-realized`) gets each one back in its own place after a restart. | not proposed |
| `feat/desktop-entry-repointed-dirs` | An app installed or updated by a NixOS switch can be suspended and relaunched without a relogin. | `fix/desktop-entry-repointed-dirs` is the same patch on upstream's current `main`, for a pull request |

`feat/fixed-size-widgets`, `feat/window-rule-snap` and `feat/window-rule-resize-on-border` came out of using images as movable widget windows (stickers, as upstream's
maintainer suggested for #344): a picture should dock to nothing, show no resize cursor, and still
resize with a binding. Each has a test that fails without it.

### What upstream did with earlier ones

Merged, and so not carried here any more: relaunch commands (#336), `toggle-decoration` (#337),
`msg bindings` (#340), the pinned-scroll fix (#333). Declined: compositor-drawn decals (#344, use
`widget = "movable"` windows), the `toggle-scratchpad` action (#334, use a script around `msg move`
and `msg pin`), and the censoring shader `toggle-obscure` (#346). The last is parked: it conflicts
with upstream's render and capture rework and would need re-porting, and upstream now scans a
fullscreen window out directly, which a shader cannot cover.

## Taking one patch

```sh
git remote add dex https://github.com/Granitosaurus/driftwm
git fetch dex
git cherry-pick dex/upstream-main..dex/feat/window-rule-snap   # or: git merge dex/feat/window-rule-snap
```

A `feat/*` branch applies to upstream's `main` as it was when the fork was last synced; if upstream
has moved, expect to resolve conflicts the way the fork's own sync does.

## How the fork is kept current

1. `upstream-main` is fast-forwarded to upstream's `main`.
2. Each `feat/*` branch is rebased onto it (`git config rerere.enabled true` remembers how earlier
   conflicts were resolved).
3. `main` is rebuilt from `upstream-main` plus the merges, the test suite is run, and a tag is
   made.

`main` therefore **can be rewritten** on a sync. Pin a tag, or a commit, if you depend on it.
Each patch is described by its own commit message.
