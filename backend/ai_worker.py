import json
import os
import sys

BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MODEL_DIR = os.path.join(BASE_DIR, "backend", "models", "qwen2.5-0.5b")

_tokenizer = None
_model = None
_device = "cpu"


def ensure_model():
    global _tokenizer, _model, _device
    if _model is not None:
        return True
    if not os.path.isdir(MODEL_DIR):
        return False
    import torch
    from transformers import AutoModelForCausalLM, AutoTokenizer

    _device = "cuda" if torch.cuda.is_available() else "cpu"
    dtype = torch.float16 if _device == "cuda" else torch.float32
    _tokenizer = AutoTokenizer.from_pretrained(MODEL_DIR, local_files_only=True)
    _model = AutoModelForCausalLM.from_pretrained(
        MODEL_DIR,
        local_files_only=True,
        torch_dtype=dtype,
        low_cpu_mem_usage=True,
    ).to(_device)
    _model.eval()
    return True


def generate_reply(system_prompt: str, user_prompt: str, max_new_tokens: int = 96) -> str:
    if not ensure_model():
        return ""
    import torch

    messages = [
        {"role": "system", "content": system_prompt},
        {"role": "user", "content": user_prompt},
    ]
    text = _tokenizer.apply_chat_template(messages, tokenize=False, add_generation_prompt=True)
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
    usr_p = f"歌词整句：{line}\n当前单词：{word}\n请给出短语组合（如有）和句中解释："
    reply = generate_reply(sys_p, usr_p, max_new_tokens=90)
    return {"ok": bool(reply), "context": reply}


def handle_chat(req: dict) -> dict:
    query = req.get("query", "")
    song = req.get("song", "")
    line = req.get("line", "")
    sys_p = "你是 SingLingo 的内置英语歌词伴学助手，自称 Singo。回答简洁准确、用中文。"
    usr_p = f"当前歌曲：{song}\n当前歌词：{line}\n用户问题：{query}"
    reply = generate_reply(sys_p, usr_p, max_new_tokens=140)
    return {"ok": bool(reply), "reply": reply or "Singo 正在加载模型，请稍后再试。"}


def handle_onboard_recommend(req: dict) -> dict:
    level = req.get("level", "6.5")
    style = req.get("style", "pop")
    sys_p = "你是 Singo（SingLingo 英语歌词助手）。根据用户的英语等级和偏好曲风，推荐2首经典英文歌（写出英文歌名和歌手），并用1句话说明学习亮点。用中文简洁回复。"
    usr_p = f"英语目标等级：雅思 {level}\n偏好曲风：{style}\n请给出推荐："
    reply = generate_reply(sys_p, usr_p, max_new_tokens=120)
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
            if cmd == "hover":
                res = handle_hover(req)
            elif cmd == "chat":
                res = handle_chat(req)
            elif cmd == "onboard":
                res = handle_onboard_recommend(req)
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
