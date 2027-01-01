# Third-Party Notices

This repository includes third-party software. Each entry lists the component,
its origin, the license, and the local path(s) where it is used.

## 1. Token Monitor — topology-beams.js

The live activity flow graph's canvas pulse renderer is vendored verbatim from
the open-source **Token Monitor** project (MIT):

- **Source**: <https://github.com/Javis603/token-monitor>
  `src/electron/renderer/dashboard/topologyBeams.js` @ commit `35caa4f1`
- **Local copies**:
  - `crates/mypulse-server/static/vendor/topology-beams.js` (Web Dashboard, embedded into server binary via `include_str!`)
  - `crates/mypulse-desktop/ui/vendor/topology-beams.js` (Tauri desktop client)
- **Used by**: Web Dashboard and desktop live activity flow graphs (`flow-graph.js`)
- **Modifications**: none — vendored verbatim with an attribution header prepended
- **License**: MIT License (full text below)

## 2. Token Monitor — design reference and adapted styles/logic

MyPulse's dashboard and desktop visual language are derived from the open-source
**Token Monitor** project:

- Repository: <https://github.com/Javis603/token-monitor>
- Reference commit: `35caa4f1ea4230c263fc13045da1cb2287f0adb0` (v0.117.0)
- License: MIT

Design tokens and interaction patterns in `crates/mypulse-server/static/tokens.css`
and parts of `static/app.css`, as well as flow-graph styling and layout/port/bezier
logic adapted into `crates/mypulse-server/static/js/flow-graph.js` and
`crates/mypulse-desktop/ui/js/flow-graph.js`, are adapted from Token Monitor's
MIT-licensed renderer under the same license above.

For the Tauri desktop shell (`crates/mypulse-desktop/`), the following design
parameters were studied and adapted: colour palette and alpha values, card
radius/padding/grid values, type scale and weights, and the macOS vibrancy material
configuration, documented in `docs/design/token-monitor-reference.md` and
`docs/design/mypulse-desktop-design-system.md`. Screenshots under
`docs/design/reference/` are taken from Token Monitor's repository showcase for
comparison purposes with attribution.

```
MIT License

Copyright (c) 2026 Javis (Token Monitor contributors)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## 3. Rust / JavaScript dependencies

Dependency licenses are reported by `cargo metadata` (`cargo deny` is not
configured). Tauri 2 and its official notification plugin are MIT / Apache-2.0.
The bundled fonts are macOS system fonts and are not redistributed.

---

All other code in this repository is original MyPulse code under the repository
LICENSE. If you add vendored third-party components, append a new numbered
section here and include an attribution header in the vendored file itself.
