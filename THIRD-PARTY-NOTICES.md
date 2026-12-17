# Third-party notices

## oyenza-studio (MIT)

Source: https://github.com/lucacadalora/oyenza-studio (crate `poni`).

Shima's island follows the approach of `poni` and re-implements it in its own code:
a topmost, non-activating tool window; Direct2D on a Direct3D 11 device (hardware with a WARP
fallback) drawing into a premultiplied flip-model swap chain shown through DirectComposition;
frames produced only while something changes; and a `--selftest` mode that renders the island's
states to PNG. Files: `src/island/render.rs`, `src/island/selftest.rs`, `src/island/mod.rs`.

```
MIT License

Copyright (c) 2026 Jatevo Labs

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

## PixelPerch (MIT)

Source: https://github.com/Rover1218/PixelPerch. Read as a reference for the island
architecture only; no PixelPerch code is included in this F0 spike.
