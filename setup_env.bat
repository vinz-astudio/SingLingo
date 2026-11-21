@echo off
chcp 65001 >nul
echo ==========================================
echo   SingLingo 一键环境安装助手
echo ==========================================
echo.
echo [1/3] 正在安装搜歌与本地 AI 所需 Python 依赖...
pip install -r requirements.txt
echo.
echo [2/3] 正在安装英文歌词词性/词形分析模型 (en_core_web_lg)...
python -m spacy download en_core_web_lg
echo.
set /p dl_ai="是否同时下载内置轻量 AI 模型 (Qwen2.5-0.5B-Instruct, 约 950MB)? [Y/N]: "
if /i "%dl_ai%"=="Y" (
    echo [3/3] 正在下载内置 AI 模型到 backend\models\qwen2.5-0.5b ...
    python -c "from transformers import AutoTokenizer, AutoModelForCausalLM; p = r'backend\models\qwen2.5-0.5b'; AutoTokenizer.from_pretrained('Qwen/Qwen2.5-0.5B-Instruct').save_pretrained(p); AutoModelForCausalLM.from_pretrained('Qwen/Qwen2.5-0.5B-Instruct').save_pretrained(p); print('内置 AI 模型安装完成！')"
) else (
    echo 已跳过 AI 模型下载（可在软件右上角 ⚙ 设置中使用「关闭 AI」或仅用规则/搜歌）。
)
echo.
echo 安装完成！现在可以直接双击运行 SingLingo.exe。
pause
