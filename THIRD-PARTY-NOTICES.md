# Third-Party Notices

This repository includes third-party software. Each entry lists the component,
its origin, the license, and the local path(s) where it is used.

## 1. Token Monitor — topology-beams.js

- **Source**: https://github.com/Javis603/token-monitor
  `src/electron/renderer/dashboard/topologyBeams.js` @ commit `35caa4f1`
- **Local copy**: `crates/mypulse-server/static/vendor/topology-beams.js`
- **Used by**: Web Dashboard live activity flow graph (`static/js/flow-graph.js`), embedded into the server binary via `include_str!`
- **Modifications**: none — vendored verbatim with an attribution header prepended
- **License**: MIT License

```
MIT License

Copyright (c) Token Monitor contributors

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

Design tokens and interaction patterns in `crates/mypulse-server/static/tokens.css`
and parts of `static/app.css` are adapted (rewritten, not copied wholesale) from
Token Monitor's MIT-licensed stylesheet; they follow the same license above.

---

All other code in this repository is original MyPulse code under the repository
LICENSE. If you add vendored third-party components, append a new numbered
section here and include an attribution header in the vendored file itself.
