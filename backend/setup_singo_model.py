"""Install the optional Windows x64 model and its local CPU runtime."""

import hashlib
import shutil
import tempfile
import urllib.request
import zipfile

from huggingface_hub import hf_hub_download, snapshot_download

from ai_worker import INSTRUCT_MODEL, INSTRUCT_GGUF_NAME, compact_model_installed


RELEASE_URL = (
    "https://github.com/ggml-org/llama.cpp/releases/download/b7300/"
    "llama-b7300-bin-win-vulkan-x64.zip"
)
RELEASE_SHA256 = "3a3718c43c850ba5970807081191cb02d25ffe5ca83e77ba4c55ed63f9b7a17a"


def install():
    if compact_model_installed(INSTRUCT_MODEL):
        return
    INSTRUCT_MODEL.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryFile() as archive:
        with urllib.request.urlopen(RELEASE_URL, timeout=60) as response:
            shutil.copyfileobj(response, archive)
        archive.seek(0)
        if hashlib.sha256(archive.read()).hexdigest() != RELEASE_SHA256:
            raise RuntimeError("llama.cpp 下载校验失败")
        with zipfile.ZipFile(archive) as runtime:
            runtime.extractall(INSTRUCT_MODEL)

    snapshot_download(
        "Qwen/Qwen3-4B-Instruct-2507", revision="cdbee75f17c01a7cc42f958dc650907174af0554",
        local_dir=INSTRUCT_MODEL, allow_patterns=["config.json", "tokenizer.json", "tokenizer_config.json", "*.jinja"],
    )
    hf_hub_download(
        "lmstudio-community/Qwen3-4B-Instruct-2507-GGUF", filename=INSTRUCT_GGUF_NAME,
        revision="4edb920b6f14e3b9284d4502a6485103d72cde05", local_dir=INSTRUCT_MODEL,
    )


if __name__ == "__main__":
    install()
