@echo off
setlocal EnableDelayedExpansion
cd /d "%~dp0"
chcp 65001 >nul
echo ==========================================
echo   SingLingo 一键环境安装助手
echo ==========================================
echo.
echo [1/2] 正在安装搜歌与歌词分析所需 Python 依赖...
python -m pip install -r requirements.txt
if errorlevel 1 goto failed
echo.
echo [2/2] 正在检查英文歌词词性和词形分析组件...
python -c "import spacy, sys; sys.exit(0 if any(spacy.util.is_package(name) for name in ('en_core_web_sm', 'en_core_web_lg')) else 1)"
if errorlevel 1 (
    python -m spacy download en_core_web_sm
    if errorlevel 1 goto failed
)
echo.
set "singo_extra="
set /p singo_extra="选装本地 AI：[回车] 跳过（默认） [4] 下载 4B："
if "!singo_extra!"=="4" (
    python -m pip install "transformers>=4.51"
    if errorlevel 1 goto failed
    python backend\setup_singo_model.py
    if errorlevel 1 goto failed
)
echo.
echo 安装完成！现在可以直接双击运行 SingLingo.exe。
pause
exit /b 0

:failed
echo 安装未完成。修正上面的错误后，重新运行此脚本。
pause
exit /b 1
