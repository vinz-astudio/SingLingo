import json
import importlib.util
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener
import time

BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MODELS_DIR = Path(BASE_DIR, "backend", "models")
LEGACY_MODEL = MODELS_DIR / "qwen2.5-0.5b"
INSTRUCT_MODEL = MODELS_DIR / "qwen3-4b-instruct-q4"
GGUF_NAME = "Qwen3-1.7B-Q4_K_M.gguf"
INSTRUCT_GGUF_NAME = "Qwen3-4B-Instruct-2507-Q4_K_M.gguf"


def compact_weights(path):
    return path / (INSTRUCT_GGUF_NAME if path.resolve() == INSTRUCT_MODEL else GGUF_NAME)


def compact_model_installed(path):
    return compact_weights(path).is_file() and all((path / name).is_file() for name in (
        "llama-cli.exe", "llama.dll", "config.json", "tokenizer.json", "tokenizer_config.json",
    ))


def installed_model(path):
    if compact_model_installed(path):
        return True
    if not (path / "config.json").is_file():
        return False
    if (path / "model.safetensors").is_file() or (path / "pytorch_model.bin").is_file():
        return True
    index = path / "model.safetensors.index.json"
    if not index.is_file():
        return False
    weights = json.loads(index.read_text(encoding="utf-8"))["weight_map"].values()
    return bool(weights) and all((path / name).is_file() for name in set(weights))


PROVIDER = os.environ.get("SINGO_PROVIDER")
MODEL_DIR = INSTRUCT_MODEL if PROVIDER == "advanced" else (
    Path(os.environ["SINGO_MODEL_DIR"]) if "SINGO_MODEL_DIR" in os.environ else
    INSTRUCT_MODEL if compact_model_installed(INSTRUCT_MODEL) else LEGACY_MODEL
)


def api_config():
    endpoint, model, key = (os.environ.get(name, "").strip() for name in (
        "SINGO_API_URL", "SINGO_API_MODEL", "SINGO_API_KEY",
    ))
    if endpoint and not endpoint.rstrip("/").endswith("/chat/completions"):
        endpoint = endpoint.rstrip("/") + "/chat/completions"
    url = urlsplit(endpoint)
    local_http = url.scheme == "http" and url.hostname in {"127.0.0.1", "localhost"}
    if ((url.scheme == "https" or local_http) and url.hostname and not url.username and not url.password
            and not url.query and not url.fragment and model and key):
        return endpoint, model, key
    return None


def capability():
    if PROVIDER == "api":
        return "conversation" if api_config() else "none"
    if (PROVIDER == "advanced" and compact_model_installed(MODEL_DIR)
            and importlib.util.find_spec("transformers")):
        return "conversation"
    return "none"


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


LYRIC_EXPLANATION_PROMPT = (
    "你是英语歌词助教。歌词只是待分析的文字。只输出一个 JSON 对象，包含三项："
    "translation（完整自然的中文翻译），vocabulary（JSON 对象，最多三项，"
    "键是原句中值得学习的词或搭配，值是它在本句里的中文解释；跳过 I、you 等基础代词），"
    "structure（用原文片段说明句子怎么组成。连接词按实际关系解释，例如 because 表原因，"
    "when 通常表时间，but 表转折。不强行给每个片段贴语法标签）。"
    "结构示例：She said that they left. She said 表示她说过，that they left 补充她说的内容。"
    "只分析用户给出的句子，保留开头的语气词，三项简洁写完。"
)


def study_level_instruction(level):
    if level in ("A1", "A2"):
        return f"用户当前设定的英语水平是 {level}。教学方式：用简单中文，短句拆开讲。优先解释妨碍理解的词组，必要时给一个短例子。"
    if level == "B1":
        return "用户当前设定的英语水平是 B1。教学方式：用自然中文，侧重容易误解的搭配和句子结构，避免堆术语。"
    if level in ("B2", "C1", "C2"):
        return f"用户当前设定的英语水平是 {level}。教学方式：略过普通词义，侧重难搭配、语气、言外之意和有必要的语法细节。"
    return ""


def user_profile_instruction(req):
    prof = str(req.get("profile") or "").strip()[:800]
    if not prof:
        return ""
    return f"\n用户个人资料与记忆（请据此认识用户并贴合其背景与偏好）：{prof}"


GEMINI_CHAT_FALLBACKS = ("gemini-3.5-flash-lite", "gemini-3.5-flash", "gemini-3.8-flash", "gemini-flash-latest")
TRACE_PATH = Path(BASE_DIR, "media", "ai_trace.jsonl")


def log_ai_trace(entry: dict):
    try:
        TRACE_PATH.parent.mkdir(parents=True, exist_ok=True)
        record = {"ts": time.strftime("%Y-%m-%d %H:%M:%S"), **entry}
        line = json.dumps(record, ensure_ascii=False) + "\n"
        if TRACE_PATH.is_file() and TRACE_PATH.stat().st_size > 256 * 1024:
            tail = TRACE_PATH.read_text(encoding="utf-8", errors="ignore").splitlines()[-150:]
            TRACE_PATH.write_text("\n".join(tail) + "\n" + line, encoding="utf-8")
        else:
            with TRACE_PATH.open("a", encoding="utf-8") as fh:
                fh.write(line)
    except Exception:
        pass


def call_api_chat(messages, max_new_tokens=320, tools=None):
    config = api_config()
    if not config:
        raise RuntimeError("API 未配置完整（需填写 URL、Model、Key）")
    endpoint, model, key = config
    is_google = "generativelanguage.googleapis.com" in endpoint
    models = ([model] + [m for m in GEMINI_CHAT_FALLBACKS if m != model]) if is_google else [model]
    opener = build_opener(NoRedirect())
    last_err = None
    result = None
    used_model = model
    t0 = time.monotonic()
    for candidate in models:
        used_model = candidate
        payload = {"model": candidate, "messages": messages, "max_tokens": max_new_tokens}
        if tools:
            payload["tools"] = tools
        data = json.dumps(payload).encode()
        for attempt in range(2):
            request = Request(endpoint, data=data, headers={
                "Authorization": f"Bearer {key}", "Content-Type": "application/json",
            })
            try:
                with opener.open(request, timeout=25) as response:
                    result = json.loads(response.read(256 * 1024))
                break
            except HTTPError as e:
                detail = ""
                try:
                    detail = e.read(512).decode("utf-8", "ignore").strip()[:140]
                except Exception:
                    pass
                last_err = RuntimeError(f"HTTP {e.code} ({candidate})" + (f": {detail}" if detail else ""))
                if e.code in (429, 500, 503):
                    time.sleep(0.6 * (attempt + 1))
                    continue
                break
            except Exception as e:
                last_err = RuntimeError(f"{e} ({candidate})")
                break
        if result is not None:
            break
    elapsed_ms = int((time.monotonic() - t0) * 1000)
    if result is None:
        err = last_err or RuntimeError("API 请求失败")
        log_ai_trace({"source": "ai_worker", "ok": False, "model": used_model, "elapsed_ms": elapsed_ms, "error": str(err)})
        raise err
    msg = result["choices"][0]["message"]
    tool_calls = msg.get("tool_calls") or []
    if tool_calls and isinstance(tool_calls, list):
        fn = tool_calls[0].get("function") or {}
        name = fn.get("name")
        args_raw = fn.get("arguments") or "{}"
        try:
            args_obj = json.loads(args_raw) if isinstance(args_raw, str) else args_raw
        except json.JSONDecodeError:
            args_obj = {}
        if name:
            log_ai_trace({"source": "ai_worker", "ok": True, "model": used_model, "elapsed_ms": elapsed_ms, "tool_call": {"name": name, "arguments": args_obj}})
            return f'<tool_call>{json.dumps({"name": name, "arguments": args_obj}, ensure_ascii=False)}</tool_call>'
    content = (msg.get("content") or "").strip()
    log_ai_trace({"source": "ai_worker", "ok": True, "model": used_model, "elapsed_ms": elapsed_ms, "reply_preview": content[:160]})
    return content


def explain_api(line, prompt):
    messages = [
        {"role": "system", "content": prompt},
        {"role": "user", "content": line},
    ]
    return call_api_chat(messages, max_new_tokens=512)


def explain_guided(req):
    line = str(req.get("line") or "").strip()[:400]
    if not line or capability() == "none":
        return {"ok": False, "error": "API 未配置或当前句为空"}
    prompt = LYRIC_EXPLANATION_PROMPT + study_level_instruction(req.get("level")) + user_profile_instruction(req)
    if PROVIDER == "api":
        reply = explain_api(line, prompt)
    else:
        reply = generate_reply(prompt, line, max_new_tokens=230)
    text = reply.strip()
    fenced = re.search(r"```(?:json)?\s*(\{.*?\})\s*```", text, re.S)
    candidate = fenced[1] if fenced else text
    try:
        explanation = json.loads(candidate)
    except json.JSONDecodeError:
        return {"ok": False, "error": "模型未返回有效 JSON 格式"}
    if not isinstance(explanation, dict):
        return {"ok": False, "error": "模型返回结构无效"}
    labels = {"translation": "整句意思", "vocabulary": "词语与搭配", "structure": "句子结构"}
    sections = []
    for field, label in labels.items():
        value = explanation.get(field)
        if field == "vocabulary":
            if isinstance(value, dict):
                entries = [
                    f"• {str(word).strip()}：{str(note).strip()}"
                    for word, note in value.items()
                    if str(word).strip() and isinstance(note, str) and note.strip()
                ]
                if entries:
                    sections.append(f"{label}\n" + "\n".join(entries))
                continue
            if isinstance(value, list):
                entries = [f"• {str(item).strip()}" for item in value if str(item).strip()]
                if entries:
                    sections.append(f"{label}\n" + "\n".join(entries))
                continue
            if isinstance(value, str) and value.strip():
                sections.append(f"{label}：{value.strip()}")
            continue
        if field == "structure" and isinstance(value, dict):
            entries = [
                f"• {str(k).strip()}：{str(v).strip()}"
                for k, v in value.items()
                if str(k).strip() and isinstance(v, str) and v.strip()
            ]
            if not entries:
                return {"ok": False, "error": "模型未返回句子结构说明"}
            sections.append(f"{label}\n" + "\n".join(entries))
            continue
        if not isinstance(value, str) or not value.strip():
            return {"ok": False, "error": f"模型返回缺少 {field}"}
        sections.append(f"{label}：{value.strip()}")
    return {"ok": True, "reply": "\n\n".join(sections)}

def tool(name, description, *, required=(), **properties):
    return {"type": "function", "function": {
        "name": name, "description": description,
        "parameters": {"type": "object", "properties": properties, "required": list(required),
                       "additionalProperties": False},
    }}


def plus_pack_installed():
    return Path(BASE_DIR, "addons", "plus_pack", "plus_provider.py").is_file()


def build_tools(has_plus=None):
    if has_plus is None:
        has_plus = plus_pack_installed()
    align_modes = ["smart", "retime", "replace_lyrics", "replace_audio"] if has_plus else ["smart", "retime"]
    tools = [
        tool("recommend_songs", "Recommend NEW songs NOT already in 当前曲库已有歌曲列表 for English practice.",
             level={"type": "string", "enum": ["A1", "A2", "B1", "B2", "C1", "C2"]},
             style={"type": "string", "enum": ["pop", "rock", "folk", "chill"]},
             count={"type": "integer", "minimum": 1, "maximum": 5,
                    "description": "How many songs the user requested. Include 1 for a single song."},
             slow={"type": "boolean"},
             fresh={"type": "boolean", "description": "Set true whenever the user asks for 新歌 / new songs / other songs, to exclude previous suggestions and library songs."}),
        tool("delete_song", "Remove a song from the user's local library. Omit query to delete the currently playing song.",
             query={"type": "string", "description": "Song title or artist to delete. Omit for the current song."}),
        tool("play_song", "Switch to and play a song that is already in 当前曲库已有歌曲列表.",
             required=("query",), query={"type": "string", "description": "Song title or artist in the library."}),
        tool("playback_control", "Control playback: play, pause, next, prev, set playback speed, or change loop mode.",
             required=("action",),
             action={"type": "string", "enum": ["play", "pause", "next", "prev", "set_speed", "set_loop"]},
             speed={"type": "number", "minimum": 0.5, "maximum": 1.5, "description": "Playback speed when action=set_speed."},
             loop_mode={"type": "string", "enum": ["list", "single", "sentence", "shuffle"], "description": "Loop mode when action=set_loop."}),
        tool("adjust_lyric_timing", "Shift a song's lyric timing offset by a specific millisecond amount (negative = earlier, positive = later), or reset offset to 0.",
             query={"type": "string", "description": "Song title or artist in 当前曲库已有歌曲列表. Omit for the currently playing song."},
             delta_ms={"type": "integer", "minimum": -10000, "maximum": 10000, "description": "Milliseconds to shift, e.g. -500 for 0.5s earlier, 500 for 0.5s later."},
             reset={"type": "boolean", "description": "True to reset lyric timing offset to 0."}),
        tool("align_song_media", "Diagnose and fix lyric-to-audio timing alignment for any song in 当前曲库已有歌曲列表 that already has audio.",
             query={"type": "string", "description": "Song title or artist in 当前曲库已有歌曲列表 (e.g. 'Right Here Waiting'). Omit ONLY when referring to 当前正在播放歌曲."},
             mode={"type": "string", "enum": align_modes,
                   "description": "smart: listen & check alignment/offset without replacing files; retime: listen to full audio and re-timestamp every line." + (" replace_lyrics: switch synced LRC from LRCLIB; replace_audio: download/replace audio." if has_plus else "")}),
        tool("library_status", "Audit the user's local library and check which songs have or lack local audio files.",
             query={"type": "string", "description": "Optional single song title. MUST OMIT query when the user asks to check all songs / other songs in the library."}),
        tool("start_vocab_quiz", "Open SingLingo's interactive vocabulary mini-quiz (word meaning, lyric cloze with original audio snippet, or 3-word match)."),
        tool("capabilities", "Explain SingLingo features and supported scripts."),
        tool("study_progress", "Read actual counts of songs played, vocabulary looked up, and the user's study goal."),
        tool("unsupported_feature", "Call whenever the user asks Singo to execute an operation or capability that has NO matching tool in the current tool list (e.g., custom playlists, vocal removal, singing score, exporting mp3, or online song/audio downloads when Plus Pack is absent).",
             required=("request_summary",),
             request_summary={"type": "string", "description": "Short Chinese description of what the user asked to do."}),
    ]
    if has_plus:
        tools.extend([
            tool("find_song", "Search online (Plus Pack) for NEW songs NOT yet in 当前曲库已有歌曲列表 so the user can import them. Never call this for songs already in 当前曲库已有歌曲列表.",
                 required=("query",), query={"type": "string", "description": "The song title plus artist if known."}),
            tool("find_song_by_lyric", "Identify an unknown song (Plus Pack) ONLY when the user quotes remembered English lyrics and asks which song they are from.",
                 required=("query",), query={"type": "string", "description": "Only the remembered English lyric words."}),
            tool("add_songs", "Save numbered tracks from 最近搜歌待入库候选 into the library.",
                 selection={"type": "array", "items": {"type": "integer"}, "description": "1-based candidate numbers."},
                 all={"type": "boolean", "description": "True if the user wants all displayed candidates."}),
            tool("repair_missing_audio", "Download and repair missing local mp3 files (Plus Pack) for one song or all songs marked 缺本地音频 in 当前曲库已有歌曲列表.",
                 query={"type": "string", "description": "Optional song title to download missing audio for."},
                 all_missing={"type": "boolean", "description": "Set true whenever the user asks to check or fix all other songs missing local audio in the library."}),
        ])
    return tools


TOOLS = build_tools(True)

_tokenizer = None
_model = None
_device = "cpu"
_compact_gpu = None
HIDDEN = getattr(subprocess, "CREATE_NO_WINDOW", 0)


def available_vulkan_device(model_dir):
    if not (model_dir / "ggml-vulkan.dll").is_file():
        return None
    try:
        probe = subprocess.run(
            [str(model_dir / "llama-cli.exe"), "--list-devices"], capture_output=True, encoding="utf-8",
            errors="replace", timeout=8, creationflags=HIDDEN, check=True,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    required_mib = compact_weights(model_dir).stat().st_size // (1024 * 1024) + 1024
    for device, free in re.findall(r"\s*(Vulkan\d+):.*?\((?:\d+) MiB, (\d+) MiB free\)", probe.stdout):
        if int(free) >= required_mib:
            return device
    return None


def ensure_model():
    global _tokenizer, _model, _device, _compact_gpu
    if _tokenizer is not None:
        return True
    if not installed_model(MODEL_DIR):
        return False
    from transformers import AutoTokenizer

    tokenizer = AutoTokenizer.from_pretrained(MODEL_DIR, local_files_only=True)
    if compact_model_installed(MODEL_DIR):
        _compact_gpu = available_vulkan_device(MODEL_DIR)
        _tokenizer = tokenizer
        return True
    import torch
    from transformers import AutoModelForCausalLM

    _device = "cuda" if torch.cuda.is_available() else "cpu"
    if _device == "cpu":
        torch.set_num_threads(min(6, os.cpu_count() or 4))
    dtype = torch.float16 if _device == "cuda" else torch.float32
    _model = AutoModelForCausalLM.from_pretrained(
        MODEL_DIR,
        local_files_only=True,
        torch_dtype=dtype,
        low_cpu_mem_usage=True,
    ).to(_device)
    _model.eval()
    _tokenizer = tokenizer
    return True


def generate_compact(prompt, max_new_tokens):
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder, "prompt.txt")
        path.write_text(prompt, encoding="utf-8")
        command = [
            str(MODEL_DIR / "llama-cli.exe"), "--model", str(compact_weights(MODEL_DIR)),
            "--file", str(path), "--n-predict", str(max_new_tokens),
            "--ctx-size", "4096", "--threads", "6", "--temp", "0.35", "--top-p", "0.9",
            "--repeat-penalty", "1.08", "--offline",
            "--no-conversation", "--no-display-prompt", "--no-warmup", "--simple-io",
        ]
        options = dict(capture_output=True, encoding="utf-8", errors="replace", check=True,
                       timeout=120, creationflags=HIDDEN)
        if _compact_gpu:
            try:
                run = subprocess.run([*command, "--device", _compact_gpu, "--n-gpu-layers", "99"], **options)
                return run.stdout.strip().removesuffix("[end of text]").rstrip()
            except subprocess.SubprocessError:
                pass
        run = subprocess.run([*command, "--device", "none", "--n-gpu-layers", "0"], **options)
        return run.stdout.strip().removesuffix("[end of text]").rstrip()


def generate_reply(system_prompt: str, user_prompt: str, max_new_tokens: int = 96, history=(), tools=None, *, raise_on_error: bool = False) -> str:
    messages = [
        {"role": "system", "content": system_prompt},
        *history,
        {"role": "user", "content": user_prompt},
    ]
    if PROVIDER == "api":
        try:
            return call_api_chat(messages, max_new_tokens=max_new_tokens, tools=tools)
        except Exception:
            if raise_on_error:
                raise
            return ""
    if not ensure_model():
        return ""
    options = {"tools": tools, "enable_thinking": False} if tools else {"enable_thinking": False}
    text = _tokenizer.apply_chat_template(messages, tokenize=False, add_generation_prompt=True, **options)
    if compact_model_installed(MODEL_DIR):
        return generate_compact(text, max_new_tokens)

    import torch
    inputs = _tokenizer([text], return_tensors="pt").to(_device)
    with torch.no_grad():
        out = _model.generate(
            **inputs,
            max_new_tokens=max_new_tokens,
            do_sample=False,
            pad_token_id=_tokenizer.eos_token_id,
        )
    gen_ids = out[0][inputs.input_ids.shape[1]:]
    return _tokenizer.decode(gen_ids, skip_special_tokens=True).strip()


def handle_hover(req: dict) -> dict:
    word = req.get("word", "")
    line = req.get("line", "")
    sys_p = "你是精简英语歌词助教。用1-2句中文直接说明该词在这句歌词里的准确含义；若它和前后词组成固定搭配/短语，请先点明该短语组合再解释。不要废话。"
    reference = req.get("reference") or ""
    usr_p = f"歌词整句：{line[:400]}\n当前单词：{word[:80]}\n本地词典释义：{reference[:240]}"
    reply = generate_reply(sys_p, usr_p, max_new_tokens=90)
    return {"ok": bool(reply), "context": reply}


def is_complaint_or_why_query(query):
    q = (query or "").strip()
    if any(r in q for r in ("重试", "再试", "继续", "再运行")):
        return False
    return any(p in q for p in (
        "再搞什么", "在搞什么", "在干嘛", "在干什么", "为什么不能", "为什么没",
        "为什么未", "怎么回事", "什么情况", "为何一直", "为何不能",
    ))


def handle_chat(req: dict, *, allow_tools=None) -> dict:
    if allow_tools is None:
        allow_tools = req.get("tool_protocol") == 1 and (PROVIDER == "api" or MODEL_DIR.resolve() != LEGACY_MODEL.resolve())
    has_plus = plus_pack_installed()
    active_tools = build_tools(has_plus)
    pack_note = (
        "当前已安装 Plus 加强包，可用搜歌、入库、换源与缺失音频补齐脚本。"
        if has_plus
        else "当前为开源纯净版（未安装 Plus 加强包），不具备联网搜歌、线上抓歌词与网上下载音轨脚本；遇到此类请求必须调用 unsupported_feature。"
    )
    learning_system = (
        "你是 Singo，SingLingo（听歌学英语桌面应用）的智能助手。请用用户的语言回答（中文问题用简体中文）。\n"
        f"{pack_note}\n"
        "你的定位只有两件事：英语教学 + 意图识别桥梁（把用户的可执行诉求准确映射到本轮提供给你的对应工具脚本）。\n"
        "1. 语文与英语学习：直接用文字讲清词义、搭配、语法、歌词含义、地道表达，或批改造句（无需调用工具）。\n"
        "2. 严格按脚本能力桥接，禁止空谈与伪造：\n"
        "   - 只要你理解用户的意图是要执行某个操作，必须直接调用对应的工具脚本完成，绝不在正文里假装已经做好。\n"
        "   - 绝不在给用户的回复文字中露出内部英文函数名或参数名（如不要写 `align_song_media`、`adjust_lyric_timing`、`library_status` 等，必须用中文功能名表述）。\n"
        "   - 若某歌在「当前曲库已有歌曲列表」中标注了「缺本地音频」，用户要下载/补齐音频（或顺便检查其他歌），在已提供工具时调用 `repair_missing_audio`（只问全库时 `all_missing=true`），不要调用 `align_song_media` 的 `smart` 去报错。\n"
        "   - 严格区分「当前正在播放歌曲」与「当前曲库已有歌曲列表」：点名了 B 歌就传 `query='B歌名'`；要求检查全库或其他歌时调用 `library_status` 且不要传 `query`。\n"
        "   - 当用户询问「为什么」「怎么回事」「在搞什么」等质疑/排查类问题且未要求重新执行时，直接用通俗中文结合上下文说明真实原因，禁止重复触发之前失败过的操作。\n"
        "   - **严禁承诺或编造不存在的功能**：如果用户要求执行的操作在本轮工具列表里找不到对应脚本（例如自建独立歌单、AI 唱歌评分、人声消除伴奏、导出 MP3，或纯净版下要求网上搜歌/下歌），立刻调用 `unsupported_feature` 或明确回复当前版本不具备该功能，不要给虚假选项。\n"
        "3. 工具使用解答：准确介绍 SingLingo 的用法（左侧 ⋮⋮ 把手跨屏拖动歌词条、顶部/底部停靠、歌词校准、悬停查词与生词本导出 Anki、API 设置、生词小考三种题型轮换、曲库本地 MP3/WAV/M4A/LRC 导入、设置页导入加强包等）。"
    )
    history = []
    recent = (req.get("history") or [])[-6:]
    for turn in recent:
        question = turn.get("question", "").strip()
        answer = turn.get("answer", "").split("\n\nAI 生成", 1)[0].strip()
        if question and answer:
            history.extend([
                {"role": "user", "content": question[:400]},
                {"role": "assistant", "content": answer[:600]},
            ])
    query = (req.get("query") or "").strip()[:1000]
    candidates = req.get("candidates") or []
    call_tools = active_tools if (allow_tools and not is_complaint_or_why_query(query)) else None

    if instruction := study_level_instruction(req.get("level")):
        learning_system += "\n" + instruction
    if prof := user_profile_instruction(req):
        learning_system += prof
    context = [
        f"{heading}：{req[key][:limit]}" for key, heading, limit in (
            ("song", "当前正在播放歌曲", 120),
            ("line", "当前播放句歌词", 400),
            ("playback", "播放与歌词状态", 240),
            ("library", "当前曲库已有歌曲列表", 1600),
            ("grammar_reference", "本地语法资料", 500),
            ("reference", "本地词句参考", 420),
        ) if req.get(key)
    ]
    if candidates:
        context.append("最近搜歌待入库候选：\n" + "\n".join(
            f"{i}. {name[:160]}" for i, name in enumerate(candidates[:5], 1)
        ))
    prompt = "\n".join(["<当前上下文>", *context, "</当前上下文>", f"用户问题：{query}"]) if context else query

    try:
        reply = generate_reply(
            learning_system,
            prompt,
            max_new_tokens=600,
            history=history,
            tools=call_tools,
            raise_on_error=True,
        )
    except Exception as e:
        log_ai_trace({"source": "handle_chat", "ok": False, "query": query[:160], "error": str(e)})
        return {"ok": False, "error": str(e)}

    result = parse_chat_output(reply, bool(call_tools), active_tools)
    if call_tools:
        action = result.get("action")
        if action:
            if action["name"] == "recommend_songs" and "count" not in action["arguments"]:
                count = requested_song_count(query)
                if count is not None:
                    action["arguments"]["count"] = count
            if action["name"] == "add_songs" and not candidates:
                return {
                    "ok": True,
                    "app_reply": True,
                    "reply": "当前没有待确认的搜歌候选列表；请直接告诉我想添加哪首歌，我先帮你搜索。",
                }
            if action["name"] == "align_song_media":
                if action["arguments"].get("mode") in ("replace_lyrics", "replace_audio"):
                    ql = query.lower()
                    if not any(k in ql for k in (
                        "换", "替", "重下", "重新下", "下音频", "下载", "补齐",
                        "新歌词", "新音频", "replace", "switch", "change", "download",
                    )):
                        action["arguments"]["mode"] = "smart"
            if action["name"] == "library_status":
                named = action["arguments"].get("query")
                if isinstance(named, str) and candidates and not any(
                    named.casefold() in text.casefold()
                    for text in [query, *(message["content"] for message in history if message["role"] == "user")]
                ):
                    action["arguments"].pop("query")
                if any(k in query for k in ("其他歌", "所有歌", "全部歌", "曲库里还有", "哪些歌缺")):
                    action["arguments"].pop("query", None)
            result["tools_enabled"] = True
            return result
        if result["ok"] and result.get("reply"):
            result["tools_enabled"] = True
            return result
        return {"ok": False, "error": "模型未返回有效回复"}

    if result["ok"] and result.get("reply"):
        result["tools_enabled"] = bool(allow_tools)
        return result
    return {"ok": False, "error": "模型未返回有效回复"}


def requested_song_count(query):
    chinese = re.search(r"(?<!\d)(\d+|[一二两三四五])\s*首", query)
    english = re.search(
        r"\b(\d+|one|two|three|four|five)(?:\s+[\w-]+){0,3}\s+(?:songs?|tracks?)\b", query, re.I,
    )
    match = chinese or english
    if match is None:
        return None
    word = match[1].lower()
    numbers = {"一": 1, "二": 2, "两": 2, "三": 3, "四": 4, "五": 5,
               "one": 1, "two": 2, "three": 3, "four": 4, "five": 5}
    return max(1, min(5, int(word) if word.isdecimal() else numbers[word]))


COMPLETION_CLAIM = re.compile(
    r"^(?:好的[，,。！!\s]*)?(?:我(?:已经?|已为你)|已经?|All done\b|I (?:have )?)"
    r"[^\n]{0,45}(?:加入|添加|入库|下载|播放|保存|added|downloaded|saved|played)",
    re.I,
)

LIBRARY_TERMS = re.compile(r"曲库|歌库|歌单|入库|添加歌曲|下载歌曲|播放歌曲|playlist|library|add (?:a|the) (?:song|track)", re.I)
ACCESS_CLAIM = re.compile(
    r"(?:我|Singo).{0,18}(?:无法|不能|不具备|没有.{0,8}权限)|"
    r"没有.{0,8}(?:操作权限|访问权限)|"
    r"\b(?:I|Singo)\s+(?:cannot|can't|(?:don’t|don't|do not) have (?:access|permission))\b",
    re.I,
)


def claims_library_access_limit(reply):
    return bool(LIBRARY_TERMS.search(reply) and ACCESS_CLAIM.search(reply))


INTERNAL_TOOL_LABELS = {
    "align_song_media": "歌词/音频对齐",
    "adjust_lyric_timing": "歌词偏移微调",
    "repair_missing_audio": "缺失音频补齐",
    "library_status": "曲库检查",
    "find_song": "在线搜歌",
    "find_song_by_lyric": "歌词找歌",
    "add_songs": "歌曲入库",
    "recommend_songs": "歌曲推荐",
    "delete_song": "删除歌曲",
    "play_song": "播放歌曲",
    "playback_control": "播放控制",
    "start_vocab_quiz": "生词小考",
    "unsupported_feature": "功能能力检查",
}


def sanitize_internal_identifiers(reply):
    out = reply
    for ident, label in INTERNAL_TOOL_LABELS.items():
        out = out.replace(f"（`{ident}`）", "").replace(f"(`{ident}`)", "")
        out = out.replace(f"`{ident}`", f"「{label}」").replace(ident, f"「{label}」")
    return out


def parse_chat_output(reply, allow_tools, active_tools=None):
    tool_list = active_tools if active_tools is not None else TOOLS
    call = re.fullmatch(r"<tool_call>\s*(.*?)\s*</tool_call>\s*", reply, re.S)
    if call:
        try:
            action = json.loads(call[1])
        except json.JSONDecodeError:
            return {"ok": False}
        if allow_tools and isinstance(action, dict) and isinstance(action.get("arguments"), dict):
            definition = next((
                item["function"] for item in tool_list if item["function"]["name"] == action.get("name")
            ), None)
            if definition:
                schema = definition["parameters"]
                keys = action["arguments"].keys()
                if keys <= schema["properties"].keys() and keys >= set(schema["required"]):
                    return {"ok": True, "action": action}
        return {"ok": False}
    if "<tool_call>" in reply or "</tool_call>" in reply:
        return {"ok": False}
    clean = sanitize_internal_identifiers(reply)
    if COMPLETION_CLAIM.search(clean) or claims_library_access_limit(clean):
        if allow_tools:
            return {"ok": True, "reply": clean, "tools_enabled": True}
        return {"ok": True, "app_reply": True, "reply": "这轮没有执行曲库操作。请告诉我你想处理哪首歌。"}
    return {"ok": bool(clean), "reply": clean, "tools_enabled": allow_tools}


def handle_sentence(req: dict) -> dict:
    prev_l = req.get("prev", "")
    curr_l = req.get("curr", "")
    next_l = req.get("next", "")
    sys_p = "你是英语歌词助教 Singo。请结合上下文歌词，用简练中文给出当前句的准确翻译，并用1句话点明它在前后句语境中的含义或语气。" + user_profile_instruction(req)
    usr_p = f"上句：{prev_l or '(无)'}\n当前句：{curr_l}\n下句：{next_l or '(无)'}\n请给出整句翻译与上下文理解："
    reply = generate_reply(sys_p, usr_p, max_new_tokens=130)
    return {"ok": bool(reply), "reply": reply}


def handle_verify_vocals(req: dict) -> dict:
    line = req.get("line", "")
    sys_p = "判断英文歌词中哪些词纯属拟声词或无实义哼唱词（如 ooh, la, na, yeah, whoa）。只返回逗号分隔的英文单词，没有则返回 NONE。"
    usr_p = f"歌词：{line}"
    reply = generate_reply(sys_p, usr_p, max_new_tokens=32)
    vocals = []
    if reply and "NONE" not in reply.upper():
        vocals = [w.strip().lower() for w in reply.replace("，", ",").split(",") if w.strip().isalpha()]
    return {"ok": True, "vocals": vocals}


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stdin.reconfigure(encoding="utf-8")
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        try:
            req = json.loads(raw)
            cmd = req.get("cmd")
            if cmd == "status":
                res = {"ok": True, "capability": capability()}
            elif cmd == "explain":
                res = explain_guided(req)
            elif cmd == "hover":
                res = handle_hover(req)
            elif cmd == "sentence":
                res = handle_sentence(req)
            elif cmd == "chat":
                ready = capability() == "conversation" if PROVIDER else installed_model(MODEL_DIR)
                res = handle_chat(req) if ready else {"ok": False, "error": "model unavailable"}
            elif cmd == "verify_vocals":
                res = handle_verify_vocals(req)
            elif cmd == "ping":
                res = {"ok": ensure_model()}
            else:
                res = {"ok": False, "error": "unknown cmd"}
        except Exception as e:
            res = {"ok": False, "error": str(e)}
        print(json.dumps(res, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    main()
