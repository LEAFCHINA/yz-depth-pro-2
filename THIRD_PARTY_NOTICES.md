# Third-Party Notices

This repository contains original plug-in and daemon wrapper code licensed under the [MIT License](LICENSE). It does **not** bundle model weights, Adobe SDK headers, or proprietary binaries.

## 1. Apple Depth Pro 2 Model Weights (NOT Bundled -- Critical Notice)

- Source: <https://github.com/apple-aiml-research/ml-depth-pro-2> / <https://huggingface.co/apple/DepthPro2>
- **License:** Apple Machine Learning Research Model License Agreement (`LICENSE_MODEL`).
- **Restriction:** Exclusively for **non-commercial research and academic development purposes**. Commercial exploitation, product development, or distribution of the weights or derivative conversions (ONNX / TensorRT / quantized) is strictly prohibited without a separate license from Apple.
- Users download checkpoints directly at runtime into `%LOCALAPPDATA%\BAE\DepthPro2\models\` and are solely responsible for complying with Apple's license terms.

## 2. Apple Depth Pro 2 Source Code

- Source: <https://github.com/apple-aiml-research/ml-depth-pro-2>
- License: Apple Sample Code License (permits use, modification, and redistribution with notice). Full upstream `LICENSE`, `LICENSE_MODEL`, and `ACKNOWLEDGEMENTS` are preserved under `worker/third_party/ml-depth-pro-2/`.

## 3. Meta DINOv3 License

- Referenced by Depth Pro 2 (`ACKNOWLEDGEMENTS`).
- Use of DINOv3-based models is subject to the Meta DINOv3 License (August 19, 2025), including license-copy retention, trade-control/ITAR restrictions, and restrictions on reverse engineering.

## 4. Turbo Colormap

- Author: Anton Mikhailov (Google), 2019.
- License: Apache-2.0 (`plugin/src/postprocess.rs`, `turbo_colormap`).

## 5. `timm` (PyTorch Image Models)

- Author: Ross Wightman.
- License: Apache-2.0.

## 6. Rust Crates (`plugin/Cargo.toml`)

- `after-effects-sys = "=0.4.0"`: Bindings for building compatible `.aex` plug-ins without copying Adobe SDK headers into this repository. Check upstream crate license terms before redistributing derived binaries.
- `blake3`: CC0-1.0 OR Apache-2.0.
- `serde` / `serde_json`: MIT OR Apache-2.0.
- `windows-sys`: MIT OR Apache-2.0.
- `embed-resource`: MIT (build dependency only).

## 7. Trademarks

After Effects is a trademark of Adobe Inc. BAE (BetterEffects) is an independent open-source project. This plug-in is not affiliated with, endorsed by, or sponsored by Apple Inc. or Adobe Inc.
