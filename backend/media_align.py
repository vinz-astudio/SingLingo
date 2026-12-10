import argparse
import base64
import json
import os
import re
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MEDIA_DIR = os.path.join(BASE_DIR, "media")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from analyzer import CEFRAnalyzer
from fetcher import MediaFetcher
from library_manager import LibraryManager

HIDDEN = getattr(subprocess, "CREATE_NO_WINDOW", 0)


def load_api_credentials():
    url = os.environ.get("SINGO_API_URL", "").strip()
    model = os.environ.get("SINGO_API_MODEL", "").strip()
    key = os.environ.get("SINGO_API_KEY", "").strip()
    if not key or not model:
        settings_path = Path(MEDIA_DIR) / "settings.json"
        if settings_path.is_file():
            try:
                s = json.loads(settings_path.read_text(encoding="utf-8"))
                url = url or str(s.get("api_base_url") or "").strip()
                model = model or str(s.get("api_model") or "").strip()
                key = key or str(s.get("api_key") or "").strip()
            except Exception:
                pass
    return url, model, key


def is_gemini_key_or_url(url, key):
    return ("generativelanguage.googleapis.com" in url) or key.startswith(("AIza", "AQ."))


def get_audio_duration_sec(mp3_path):
    try:
        out = subprocess.run(
            ["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "default=noprint_wrappers=1:nokey=1", str(mp3_path)],
            capture_output=True, encoding="utf-8", errors="replace", timeout=10, creationflags=HIDDEN, check=True,
        )
        return float(out.stdout.strip())
    except Exception:
        return None


def encode_audio_snippet(mp3_path, max_seconds=None):
    with tempfile.NamedTemporaryFile(suffix=".mp3", delete=False) as tf:
        tmp = tf.name
    try:
        cmd = ["ffmpeg", "-y", "-i", str(mp3_path)]
        if max_seconds:
            cmd.extend(["-t", str(int(max_seconds))])
        cmd.extend(["-ac", "1", "-ar", "16000", "-b:a", "20k", tmp])
        subprocess.run(cmd, capture_output=True, timeout=60, creationflags=HIDDEN, check=True)
        return Path(tmp).read_bytes()
    finally:
        if os.path.exists(tmp):
            os.unlink(tmp)


import time

GEMINI_AUDIO_MODELS = (
    "gemini-3.5-flash",
    "gemini-2.5-flash",
    "gemini-flash-latest",
    "gemini-3.5-flash-lite",
)
TRACE_PATH = Path(MEDIA_DIR) / "ai_trace.jsonl"


def log_align_trace(entry: dict):
    try:
        TRACE_PATH.parent.mkdir(parents=True, exist_ok=True)
        line = json.dumps({"ts": time.strftime("%Y-%m-%d %H:%M:%S"), "source": "media_align", **entry}, ensure_ascii=False) + "\n"
        with TRACE_PATH.open("a", encoding="utf-8") as fh:
            fh.write(line)
    except Exception:
        pass


def call_gemini_audio_json(audio_bytes, prompt_text, *, timeout=50):
    url, model, key = load_api_credentials()
    if not key or not model:
        raise RuntimeError("未配置 API Key 或模型")
    if not is_gemini_key_or_url(url, key):
        raise RuntimeError("AI 听音对齐目前仅支持 Google Gemini API")

    # Full multimodal models handle multi-minute audio much faster and more reliably than flash-lite
    if "lite" in model.lower():
        ordered = ["gemini-3.5-flash", model, *GEMINI_AUDIO_MODELS]
    else:
        ordered = [model, *GEMINI_AUDIO_MODELS]
    candidates = list(dict.fromkeys(ordered))

    b64 = base64.b64encode(audio_bytes).decode("ascii")
    payload = json.dumps({
        "contents": [{
            "role": "user",
            "parts": [
                {"inlineData": {"mimeType": "audio/mp3", "data": b64}},
                {"text": prompt_text},
            ],
        }],
        "generationConfig": {
            "temperature": 0.1,
            "responseMimeType": "application/json",
        },
    }).encode("utf-8")

    deadline = time.monotonic() + 120.0
    last_err = None
    for idx, candidate in enumerate(candidates):
        if time.monotonic() >= deadline - 6.0:
            break
        endpoint = f"https://generativelanguage.googleapis.com/v1beta/models/{candidate}:generateContent?key={key}"
        max_attempts = 2 if idx == 0 else 1
        for attempt in range(max_attempts):
            rem = deadline - time.monotonic()
            if rem <= 6.0:
                break
            req_timeout = min(timeout, max(12, int(rem - 2)))
            req = urllib.request.Request(endpoint, data=payload, headers={"Content-Type": "application/json"})
            t0 = time.monotonic()
            try:
                with urllib.request.urlopen(req, timeout=req_timeout) as resp:
                    data = json.loads(resp.read().decode("utf-8"))
                parts = data["candidates"][0]["content"]["parts"]
                raw_text = "".join(p.get("text", "") for p in parts).strip()
                fenced = re.search(r"```(?:json)?\s*(\{.*\}|\[.*\])\s*```", raw_text, re.S)
                parsed = json.loads(fenced[1] if fenced else raw_text)
                log_align_trace({"ok": True, "model": candidate, "elapsed_ms": int((time.monotonic() - t0) * 1000)})
                return parsed
            except urllib.error.HTTPError as e:
                last_err = f"HTTP {e.code} ({candidate})"
                log_align_trace({"ok": False, "model": candidate, "elapsed_ms": int((time.monotonic() - t0) * 1000), "error": last_err})
                if e.code in (429, 500, 503) and attempt + 1 < max_attempts:
                    time.sleep(0.8)
                    continue
                break
            except Exception as e:
                last_err = f"{e} ({candidate})"
                log_align_trace({"ok": False, "model": candidate, "elapsed_ms": int((time.monotonic() - t0) * 1000), "error": last_err})
                break
    raise RuntimeError(f"Gemini 听音服务暂时繁忙或超时，已自动轮换模型仍未成功（{last_err}）")


def is_meta_lyric_line(text):
    t = text.strip()
    if not t:
        return True
    if re.match(r"^(?:作词|作曲|编曲|制作|混音|演唱|词|曲|by\b|title\b|artist\b)\s*[:：]", t, re.I):
        return True
    return False


def song_timed_lines(song):
    lines = song.get("analysis", {}).get("lines") or []
    return [ln for ln in lines if ln.get("time") is not None and str(ln.get("raw_text") or "").strip()]


def first_sung_line(song):
    for ln in song_timed_lines(song):
        if not is_meta_lyric_line(ln["raw_text"]):
            return ln
    timed = song_timed_lines(song)
    return timed[0] if timed else None


def format_lrc_timestamp(sec):
    sec = max(0.0, float(sec))
    m = int(sec // 60)
    s = sec - m * 60
    return f"[{m:02d}:{s:05.2f}]"


def build_lrc_text(lines_with_times):
    return "\n".join(f"{format_lrc_timestamp(t)}{text}" for t, text in lines_with_times)


def update_song_lyrics_in_library(lib_mgr, song_id, new_raw_lyrics, new_duration=None):
    analyzer = CEFRAnalyzer(use_spacy=False)
    analysis = analyzer.analyze_song(new_raw_lyrics, use_ai=False)
    song = lib_mgr.songs[song_id]
    song["raw_lyrics"] = new_raw_lyrics
    song["analysis"] = analysis
    if new_duration:
        song["duration"] = new_duration
    metrics = analysis.get("metrics", {})
    tier = metrics.get("difficulty_tier", "未知")
    song["difficulty_tier"] = tier
    song["ielts_band"] = lib_mgr._cefr_to_ielts(tier)
    song["grammar_focus"] = analysis.get("grammar_focus", "")
    song["grammar_note"] = analysis.get("grammar_note", "")
    lib_mgr._save_songs()


def probe_first_sung(mp3_path, song):
    snippet = encode_audio_snippet(mp3_path, max_seconds=90)
    timed = song_timed_lines(song)
    preview = [
        {"time_sec": round(float(ln["time"]), 2), "text": ln["raw_text"]}
        for ln in timed[:6] if not is_meta_lyric_line(ln["raw_text"])
    ]
    prompt = (
        "You are an audio-to-lyric alignment expert.\n"
        f"Current song: {song.get('artist', '')} - {song.get('title', '')}\n"
        f"Current LRC opening lines: {json.dumps(preview, ensure_ascii=False)}\n"
        "Listen to this 90-second opening audio clip carefully (some songs have a 30-60s instrumental intro before vocals begin).\n"
        "Return JSON only with keys:\n"
        "- matched (boolean): true if vocals heard in this 90s clip match the opening lyrics above (ignore minor punctuation/ad-lib differences); false ONLY if this audio is a different song, pure instrumental with zero vocals in all 90s, or completely different lyrics.\n"
        "- first_sung_sec (number or null): exact timestamp in seconds (1 decimal place) when the lead vocal starts singing the FIRST line of those lyrics.\n"
        "- heard_opening (string): short phrase of the first words actually sung.\n"
        "- reason (string): brief explanation in Simplified Chinese.\n"
    )
    return call_gemini_audio_json(snippet, prompt, timeout=45)


def retime_full_song(lib_mgr, song_id, mp3_path):
    song = lib_mgr.songs[song_id]
    existing_lines = [ln for ln in (song.get("analysis", {}).get("lines") or []) if str(ln.get("raw_text") or "").strip()]
    raw_lines = [str(ln.get("raw_text") or "").strip() for ln in existing_lines]
    if not raw_lines:
        raw_lines = [
            re.sub(r"^\[\d{1,2}:\d{2}(?:\.\d{1,3})?\]\s*", "", ln).strip()
            for ln in str(song.get("raw_lyrics") or "").splitlines()
        ]
        raw_lines = [ln for ln in raw_lines if ln]
    if not raw_lines:
        return {"ok": False, "error": "当前歌曲没有可用歌词文本，无法重打时间轴。"}

    audio_dur = get_audio_duration_sec(mp3_path) or float(song.get("duration") or 300)
    full_audio = encode_audio_snippet(mp3_path, max_seconds=None)
    numbered = [{"idx": i, "text": txt} for i, txt in enumerate(raw_lines)]
    prompt = (
        "You are an audio-to-lyric timestamping expert.\n"
        f"Song: {song.get('artist', '')} - {song.get('title', '')} (duration ~{round(audio_dur, 1)}s).\n"
        "Listen to the full audio and assign the exact start timestamp (in seconds, 1 decimal place) "
        "when the vocal begins singing each lyric line below.\n"
        "Keep timestamps strictly increasing and within the song duration. Do not skip any idx.\n"
        f"Lines: {json.dumps(numbered, ensure_ascii=False)}\n"
        "Return JSON only: {\"lines\": [{\"idx\": 0, \"time\": 12.4}, ...]}"
    )
    res = call_gemini_audio_json(full_audio, prompt, timeout=55)
    items = res.get("lines") if isinstance(res, dict) else res
    if not isinstance(items, list) or not items:
        return {"ok": False, "error": "AI 未返回有效的时间轴列表。"}

    time_by_idx = {}
    for item in items:
        if isinstance(item, dict) and isinstance(item.get("idx"), int) and isinstance(item.get("time"), (int, float)):
            idx = item["idx"]
            if 0 <= idx < len(raw_lines):
                time_by_idx[idx] = max(0.0, min(audio_dur - 0.2, float(item["time"])))

    if len(time_by_idx) < max(1, len(raw_lines) // 2):
        return {"ok": False, "error": "AI 返回的时间轴行数不足，已放弃覆盖。"}

    aligned = []
    last_t = 0.0
    for i, text in enumerate(raw_lines):
        t = time_by_idx.get(i)
        if t is None:
            t = min(audio_dur - 0.2, last_t + 2.0)
        if t < last_t:
            t = min(audio_dur - 0.1, last_t + 0.1)
        last_t = round(t, 2)
        aligned.append((last_t, text))

    new_lrc = build_lrc_text(aligned)
    if len(existing_lines) == len(aligned):
        for ln, (t, _) in zip(existing_lines, aligned):
            ln["time"] = t
        song["raw_lyrics"] = new_lrc
        song["duration"] = int(round(audio_dur))
        lib_mgr._save_songs()
    else:
        update_song_lyrics_in_library(lib_mgr, song_id, new_lrc, new_duration=int(round(audio_dur)))
    return {
        "ok": True,
        "library_changed": True,
        "offset_ms": 0,
        "message": f"✨ 已用 AI 听完整首《{song.get('title')}》，并为全部 {len(aligned)} 句歌词重新打好时间轴。",
    }


def try_replace_lyrics(lib_mgr, song_id, mp3_path):
    song = lib_mgr.songs[song_id]
    audio_dur = get_audio_duration_sec(mp3_path) or float(song.get("duration") or 0)
    fetcher = MediaFetcher(MEDIA_DIR)
    if not fetcher.has_plus_pack():
        return False, "当前为开源纯净版，未安装在线歌词扩展包；可直接点击「整首重打时间轴」对齐当前歌词。"
    results = fetcher.search_lyrics(
        f"{song.get('artist', '')} {song.get('title', '')}",
        artist=song.get("artist") or None,
        title=song.get("title") or None,
    )
    current_raw = str(song.get("raw_lyrics") or "").strip()
    candidates = [
        item for item in results
        if item.get("synced_lyrics") and item.get("synced_lyrics").strip() != current_raw
    ]
    if not candidates:
        return False, "LRCLIB 没有找到其他带时间轴的歌词版本。"
    if audio_dur > 0:
        candidates.sort(key=lambda it: abs(float(it.get("duration") or audio_dur) - audio_dur))
    best = candidates[0]
    update_song_lyrics_in_library(
        lib_mgr,
        song_id,
        best["synced_lyrics"],
        new_duration=best.get("duration") or song.get("duration"),
    )
    return True, f"已从 LRCLIB 更换为时长最匹配的带时间轴歌词版本（{best.get('duration') or '?'}s）。"


def try_replace_audio(lib_mgr, song_id, mp3_path):
    from fetcher import _load_plus_provider
    provider = _load_plus_provider()
    if provider is None:
        return False, None, "当前为开源纯净版，未安装在线音轨下载/替换扩展包；可使用本地音频或「整首重打时间轴」。"
    song = lib_mgr.songs[song_id]
    if hasattr(provider, "download_or_replace_audio"):
        return provider.download_or_replace_audio(MEDIA_DIR, song, mp3_path)
    if mp3_path is None:
        return False, None, "当前扩展包版本不支持补下缺失音频，请重新导入新版加强包。"
    old_dur = get_audio_duration_sec(mp3_path)
    ok, msg = provider.replace_youtube_audio(song, mp3_path, old_dur)
    return ok, song.get("audio_url"), msg


def resolve_mp3_path(song):
    audio_url = str(song.get("audio_url") or "").strip()
    if not audio_url:
        return None
    name = audio_url.removeprefix("/media/").lstrip("/\\")
    p = Path(MEDIA_DIR) / name
    return p if p.is_file() else None


def repair_missing_songs(song_id=None, all_missing=False):
    lib_mgr = LibraryManager(MEDIA_DIR)
    from fetcher import _load_plus_provider
    provider = _load_plus_provider()
    if provider is None:
        return {
            "ok": False,
            "error": "当前为开源纯净版，未安装在线音频下载扩展包。请在「曲库」导入本地音频，或在「设置 → 扩展组件包」导入加强包。",
        }

    targets = []
    if song_id:
        song = lib_mgr.get_song(song_id)
        if not song:
            return {"ok": False, "error": "曲库中未找到该歌曲。"}
        targets.append((song_id, song))
    if all_missing or not song_id:
        seen = {sid for sid, _ in targets}
        for sid, s in lib_mgr.songs.items():
            if sid not in seen and resolve_mp3_path(s) is None:
                targets.append((sid, s))

    missing_targets = [(sid, s) for sid, s in targets if resolve_mp3_path(s) is None]
    if not missing_targets:
        return {
            "ok": True,
            "library_changed": False,
            "message": "✅ 检查完成：目标歌曲和曲库中的全部歌曲均已有完整的本地音频文件，无需补下载。",
        }

    repaired = []
    failed = []
    for sid, s in missing_targets:
        title = s.get("title") or sid
        ok, new_url, msg = try_replace_audio(lib_mgr, sid, None)
        if ok and new_url:
            lib_mgr.songs[sid]["audio_url"] = new_url
            repaired.append(title)
        else:
            failed.append(f"《{title}》：{msg}")

    if repaired:
        lib_mgr._save_songs()
    parts = []
    if repaired:
        parts.append(f"✅ 已成功下载并补齐 {len(repaired)} 首歌的本地音频：" + "、".join(f"《{t}》" for t in repaired))
    if failed:
        parts.append("⚠️ 以下歌曲未能下载成功：\n" + "\n".join(failed))
    return {
        "ok": bool(repaired) or not failed,
        "library_changed": bool(repaired),
        "repaired_count": len(repaired),
        "failed_count": len(failed),
        "message": "\n".join(parts) if parts else "未执行下载。",
        "error": "\n".join(failed) if (failed and not repaired) else None,
    }


def run_align(song_id, mode="smart"):
    if mode == "repair_missing":
        return repair_missing_songs(song_id=song_id, all_missing=(song_id is None))

    lib_mgr = LibraryManager(MEDIA_DIR)
    song = lib_mgr.get_song(song_id)
    if not song:
        return {"ok": False, "error": "曲库中未找到该歌曲。"}
    mp3_path = resolve_mp3_path(song)
    title = song.get("title", "")

    if mode in ("replace_audio", "download_audio"):
        was_missing = mp3_path is None
        ok, new_url, msg = try_replace_audio(lib_mgr, song_id, mp3_path)
        if not ok:
            return {"ok": False, "error": msg}
        if new_url and lib_mgr.songs[song_id].get("audio_url") != new_url:
            lib_mgr.songs[song_id]["audio_url"] = new_url
            lib_mgr._save_songs()
        if was_missing:
            return {
                "ok": True,
                "library_changed": True,
                "offset_ms": 0,
                "message": f"✅ {msg}",
            }
        mp3_path = resolve_mp3_path(lib_mgr.get_song(song_id))

    if not mp3_path:
        return {"ok": False, "error": f"《{title}》当前没有本地音频文件，无法听音对齐；如已安装 Plus 加强包可直接下载补齐音频。"}

    notes = []
    library_changed = mode in ("replace_audio", "download_audio")

    if mode == "retime":
        return retime_full_song(lib_mgr, song_id, mp3_path)

    if mode == "replace_lyrics":
        ok, msg = try_replace_lyrics(lib_mgr, song_id, mp3_path)
        notes.append(msg)
        if not ok:
            return {"ok": False, "error": msg}
        library_changed = True
        song = lib_mgr.get_song(song_id)
        try:
            probe = probe_first_sung(mp3_path, song)
        except Exception:
            return {
                "ok": True,
                "library_changed": True,
                "offset_ms": 0,
                "message": f"✅ {msg}（已切换为时长最匹配的歌词版本并重置偏移，可直接播放核对。）",
            }
    else:
        first_line = first_sung_line(song)
        if not first_line:
            return {
                "ok": True,
                "matched": False,
                "library_changed": library_changed,
                "offset_ms": None,
                "message": f"⚠️ 《{title}》当前是纯文本歌词（没有时间轴），未擅自更换素材。你可以点击下方「换一个歌词版本」或「整首重打时间轴」。",
            }
        probe = probe_first_sung(mp3_path, song)

    first_line = first_sung_line(song)
    audio_dur = get_audio_duration_sec(mp3_path) or 0.0
    lrc_dur = float(song.get("duration") or 0.0)
    dur_gap_note = (
        f"；音频实际时长 {audio_dur:.0f}s vs 当前歌词版本 {lrc_dur:.0f}s，建议优先点击「换一个歌词版本」匹配同长版本"
        if audio_dur > 0 and lrc_dur > 0 and abs(audio_dur - lrc_dur) >= 8.0
        else ""
    )

    matched = bool(probe.get("matched", True))
    reason = str(probe.get("reason") or "").strip()

    if not matched:
        prefix = "；".join(notes) + "\n" if notes else ""
        return {
            "ok": True,
            "matched": False,
            "library_changed": library_changed,
            "offset_ms": 0 if library_changed else None,
            "message": f"{prefix}⚠️ AI 听音发现《{title}》当前音频与歌词版本不匹配（{reason}{dur_gap_note}），未擅自更换素材。你可以直接点击下方按钮处理。",
        }

    first_sung_sec = probe.get("first_sung_sec")
    if not isinstance(first_sung_sec, (int, float)) or not first_line:
        if library_changed:
            return {
                "ok": True,
                "library_changed": True,
                "offset_ms": 0,
                "message": f"✅ {'；'.join(notes)}（已应用新素材并重置偏移。）",
            }
        return {"ok": False, "error": f"AI 未能定位第一句开口时间（{reason}）。"}

    lrc_first_sec = float(first_line["time"])
    offset_ms = int(round((float(first_sung_sec) - lrc_first_sec) * 1000.0))
    offset_ms = max(-30_000, min(30_000, offset_ms))
    if abs(offset_ms) < 150:
        offset_ms = 0

    edition_warn = (
        f"\n💡 提示：音频总长 {audio_dur:.0f}s 与当前歌词版本 {lrc_dur:.0f}s 相差约 {abs(audio_dur - lrc_dur):.0f}s，若中后段仍有错位，可点下方「换一个歌词版本」或「整首重打时间轴」。"
        if mode == "smart" and audio_dur > 0 and lrc_dur > 0 and abs(audio_dur - lrc_dur) >= 12.0
        else ""
    )
    prefix = "；".join(notes) + "\n" if notes else ""
    if offset_ms == 0:
        msg = f"{prefix}✅ AI 听音核对：《{title}》当前歌词与音频已对齐（开口 {first_sung_sec:.1f}s，{reason}）。{edition_warn}"
    else:
        direction = "延后" if offset_ms > 0 else "提前"
        msg = (
            f"{prefix}🎧 AI 听音校对完成：《{title}》实际开口在 {first_sung_sec:.1f}s，"
            f"已将歌词自动{direction} {abs(offset_ms) / 1000.0:.2f} 秒。（{reason}）{edition_warn}"
        )
    return {
        "ok": True,
        "library_changed": library_changed,
        "offset_ms": offset_ms,
        "message": msg,
    }


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser()
    parser.add_argument("--song-id", default=None)
    parser.add_argument("--all-missing", action="store_true")
    parser.add_argument(
        "--mode",
        default="smart",
        choices=["smart", "retime", "replace_lyrics", "replace_audio", "download_audio", "repair_missing"],
    )
    args = parser.parse_args()
    try:
        if args.mode == "repair_missing":
            res = repair_missing_songs(song_id=args.song_id, all_missing=args.all_missing or args.song_id is None)
        elif not args.song_id:
            res = {"ok": False, "error": "缺少 --song-id 参数。"}
        else:
            res = run_align(args.song_id, args.mode)
    except Exception as e:
        res = {"ok": False, "error": str(e)}
    print(json.dumps(res, ensure_ascii=False))


if __name__ == "__main__":
    main()
