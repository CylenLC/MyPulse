# Third-party notices

## Token Monitor — topology-beams.js (vendored source)

The live activity flow graph's canvas pulse renderer is vendored verbatim from
the open-source **Token Monitor** project (MIT):

- Source: <https://github.com/Javis603/token-monitor>
  `src/electron/renderer/dashboard/topologyBeams.js` @ commit `35caa4f1`
- Local copy: `crates/mypulse-desktop/ui/vendor/topology-beams.js`
- Used by: `crates/mypulse-desktop/ui/js/flow-graph.js` (live flow graph card)
- Modifications: none — attribution header prepended only
- License: MIT (full text below)

## Token Monitor — design reference

This project's desktop visual language is derived from the open-source
**Token Monitor** project:

- Repository: <https://github.com/Javis603/token-monitor>
- Reference commit: `35caa4f1ea4230c263fc13045da1cb2287f0adb0` (v0.117.0)
- License: MIT

Except for the vendored `topology-beams.js` above, no other Token Monitor
source code, HTML markup, icons or brand assets are copied into
the MyPulse runtime. The following design parameters were studied and adapted:
colour palette and alpha values, card radius/padding/grid values, type scale and
weights, the macOS `vibrancy: 'hud'` + always-active material configuration,
and the glass-shell/reduced-transparency handling. The mapping is documented in
`docs/design/token-monitor-reference.md` and
`docs/design/mypulse-desktop-design-system.md`. Screenshots under
`docs/design/reference/` are taken from Token Monitor's repository showcase for
comparison purposes with attribution.

```
MIT License

Copyright (c) 2026 Javis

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

## Rust / JavaScript dependencies

Dependency licenses are reported by `cargo metadata` (`cargo deny` is not
configured). Tauri 2 and its official notification plugin are MIT / Apache-2.0.
The bundled fonts are macOS system fonts and are not redistributed.
