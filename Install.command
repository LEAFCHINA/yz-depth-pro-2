#!/usr/bin/env bash
set -u
cd "$(dirname "$0")" || exit 1
echo "============================================================================"
echo " YZ Depth pro2 -- One-Click Installer (macOS Apple Silicon)"
echo " YZ Depth pro2 -- 一键安装向导 (macOS Apple Silicon)"
echo "============================================================================"
echo ""
bash ./scripts/install.sh --setup-worker --managed
RC=$?
echo ""
if [[ "$RC" -ne 0 ]]; then
    echo "[ERROR] Installation failed with exit code $RC. / 安装失败，退出码 $RC。"
else
    echo "[OK] Done! You can safely close this Terminal window. / 完成！可以安全关闭终端窗口。"
fi
read -r -p "Press Enter to close / 按回车键关闭..." _
exit "$RC"
