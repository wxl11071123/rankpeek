# Windows 安装包

在仓库根目录用 PowerShell 执行 [构建步骤](../README.md#本地构建)。安装 NSIS 3 后，若脚本没有自动找到 makensis.exe，请设置 NSIS_MAKENSIS 为其完整路径。

可通过 -Exe 指定已编译的安装版主程序，或使用 -Build 先编译。默认输出在 installer/dist。便携版直接分发 portable 特性编译的单文件，无需 NSIS。
