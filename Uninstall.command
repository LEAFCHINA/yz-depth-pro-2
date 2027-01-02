#!/usr/bin/env bash
set -u
cd "$(dirname "$0")" || exit 1
echo "============================================================================"
echo " YZ Depth pro2 -- Uninstaller (macOS Apple Silicon)"
echo " YZ Depth pro2 -- 卸载向导 (macOS Apple Silicon)"
echo "============================================================================"
echo ""
bash ./scripts/uninstall.sh
RC=$?
echo ""
if [[ "$RC" -ne 0 ]]; then
    echo "[ERROR] Uninstall failed with exit code $RC. / 卸载失败，退出码 $RC。"
else
    echo "[OK] Done! You can safely close this Terminal window. / 完成！可以安全关闭终端窗口。"
fi
read -r -p "Press Enter to close / 按回车键关闭..." _
exit "$RC"
