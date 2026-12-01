# Third-party licenses

MetalPDF's own source code is licensed under the MIT License (see [LICENSE](LICENSE)).

## PDFium

The installer and the portable archive include `pdfium.dll`, [PDFium](https://pdfium.googlesource.com/pdfium/), the PDF engine of Chromium, which parses and renders every document the program shows. The program loads it from its own folder at run time.

The included build comes from [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries), release [chromium/8111](https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8111), file `pdfium-win-x64.tgz` (PDFium 158.0.8111.0). `tools/get_pdfium.py` downloads exactly this build and checks its SHA-256 (`3452d11031050ec65e57f180215b57b9e6d465e3fbedafa8a77ad90885c7d23e`).

PDFium is licensed under the **BSD 3-Clause License**; the libraries built into the DLL (FreeType, libjpeg-turbo, OpenJPEG, libpng, zlib, HarfBuzz, ICU, Little-CMS, Abseil, Highway, simdutf, agg, fast_float, dragonbox, llvm-libc) are under their own permissive licences. All of their texts are in [licenses/PDFium-LICENSE.txt](licenses/PDFium-LICENSE.txt), written by `tools/get_pdfium.py` from the archive's `licenses/` folder.

## Caly.Rendering.Scene3D and prc-rs

The readers of PRC, the 3D format of CAD exports in PDF documents (`src/prc/`), and of U3D (`src/u3d/`) are ports to Rust of the readers of [Caly.Rendering.Scene3D](https://github.com/CalyPdf/Caly.Rendering.Scene3D) (C#), whose PRC reader's bit-level decoders, table of the PRC double encoding (`src/prc/double_table.rs`) and description of the format's structures come from [prc-rs](https://github.com/ralovich/prc-rs). Both are licensed under the MIT License:

> Caly.Rendering.Scene3D: Copyright (c) 2026 BobLd
>
> prc-rs: Copyright (c) 2025,2026 Kristof Ralovich
>
> Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## egui / eframe

The user interface uses [egui and eframe](https://github.com/emilk/egui), licensed under the MIT License or the Apache License 2.0, and further Rust crates under permissive licenses (MIT, Apache 2.0, BSD, ISC, Zlib, BSL, Unicode), compiled into `metalpdf.exe`, together with the fonts egui embeds (Ubuntu Font Licence, SIL Open Font License 1.1, MIT). Their licence texts and copyright notices are in [licenses/THIRD_PARTY_NOTICES.txt](licenses/THIRD_PARTY_NOTICES.txt), written by `tools/notices.py` from `Cargo.lock`; the program also shows them in its About window (**Licenses…**).
