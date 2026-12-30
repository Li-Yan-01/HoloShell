## 安装

| 系统 | 文件 |
| --- | --- |
| macOS（Apple Silicon） | `HoloShell_*_aarch64.dmg` |
| macOS（Intel） | `HoloShell_*_x64.dmg` |
| Windows（x64） | `HoloShell_*_x64-setup.exe` 或 `HoloShell_*_x64_en-US.msi` |
| Windows（ARM64） | `HoloShell_*_arm64-setup.exe` |

安装包没有签名，第一次打开会被系统拦下：

- **macOS**：到「系统设置 → 隐私与安全性」点「仍要打开」，或在终端执行
  `xattr -dr com.apple.quarantine /Applications/HoloShell.app`
- **Windows**：在 SmartScreen 弹窗里点「更多信息 → 仍要运行」

`SHA256SUMS.txt` 是各文件的 SHA-256 校验和。使用前请先看[安全说明](https://github.com/Li-Yan-01/HoloShell/blob/main/SECURITY.md)。
