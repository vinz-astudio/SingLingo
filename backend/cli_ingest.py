import os
import sys
import json
import re
import traceback
from contextlib import redirect_stdout

BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MEDIA_DIR = os.path.join(BASE_DIR, "media")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from analyzer import CEFRAnalyzer
from fetcher import MediaFetcher, PlusPackMissingError
from library_manager import LibraryManager


import subprocess


def matching_tracks(fetcher, query):
    artist, separator, title = query.partition(" - ")
    results = fetcher.search_lyrics(
        query,
        artist=artist.strip() if separator else None,
        title=title.strip() if separator else None,
        raise_on_error=True,
    )
    if not results:
        return []
    if not separator or not artist.strip() or not title.strip():
        return sorted(results, key=lambda item: not bool(item.get("synced_lyrics")))
    artist_cf, title_cf = artist.strip().casefold(), title.strip().casefold()
    exact = [
        item for item in results
        if (item.get("artist_name") or "").strip().casefold() == artist_cf
        and (item.get("track_name") or "").strip().casefold() == title_cf
    ]
    if exact:
        return sorted(exact, key=lambda item: not bool(item.get("synced_lyrics")))
    fuzzy = [
        item for item in results
        if re.search(rf"\b{re.escape(artist_cf)}\b", (item.get("artist_name") or "").casefold())
        and re.search(rf"\b{re.escape(title_cf)}\b", (item.get("track_name") or "").casefold())
    ]
    return sorted(fuzzy, key=lambda item: not bool(item.get("synced_lyrics")))


def find_track(fetcher, query):
    matches = matching_tracks(fetcher, query)
    return matches[0] if matches else None


def probe_mp3_duration(audio_url):
    if not audio_url:
        return None
    name = str(audio_url).removeprefix("/media/").lstrip("/\\")
    mp3 = os.path.join(MEDIA_DIR, name)
    if not os.path.isfile(mp3):
        return None
    try:
        out = subprocess.run(
            ["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "default=noprint_wrappers=1:nokey=1", mp3],
            capture_output=True, encoding="utf-8", errors="replace", timeout=8,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0), check=True,
        )
        return float(out.stdout.strip())
    except Exception:
        return None


def search_candidates(fetcher, query):
    def words(text):
        return sorted(re.findall(r"[^\W_]+", text.casefold()))

    query_words = words(query)
    ranked = {}
    for item in fetcher.search_lyrics(query, raise_on_error=True):
        artist = (item.get("artist_name") or "").strip()
        title = (item.get("track_name") or "").strip()
        if not artist or not title:
            continue
        label = f"{artist} - {title}"
        exact = query_words in (words(label), words(title), words(artist))
        score = (not exact, not item.get("has_synced"), len(label))
        previous = ranked.get(label.casefold())
        if previous is None or score < previous[0]:
            ranked[label.casefold()] = (score, label)
    return [label for _, label in sorted(ranked.values())[:5]]


def failure(code, message):
    return {"ok": False, "code": code, "error": message}


def run(args):
    flags = {"--no-ai", "--search-only", "--require-audio"}
    query = " ".join(arg for arg in args if arg not in flags).strip()
    if not query:
        return failure("missing_query", "请输入歌名或歌手。")

    fetcher = MediaFetcher(MEDIA_DIR)
    try:
        if "--search-only" in args:
            return {"ok": True, "matches": search_candidates(fetcher, query)}
        matches = matching_tracks(fetcher, query)
        item = matches[0] if matches else None
    except PlusPackMissingError as e:
        return failure("plus_pack_missing", str(e))
    except (OSError, ValueError, AttributeError, TypeError):
        traceback.print_exc()
        return failure("lyrics_service", "暂时无法从歌词服务获取歌曲。请检查网络后重试。")
    if not item:
        return failure("not_found", "歌词服务没有找到这首歌。请核对歌名和歌手。")

    use_ai = "--no-ai" not in args
    if use_ai:
        os.environ["SINGO_MODEL_DIR"] = os.path.join(BASE_DIR, "backend", "models", "qwen2.5-0.5b")
    try:
        analyzer = CEFRAnalyzer()
    except (OSError, ImportError):
        traceback.print_exc()
        return failure("analysis_setup", "本机的英语分析组件无法加载。请运行项目中的 setup_env.bat 后重试入库。")

    safe_name = f"{item['artist_name']}_{item['track_name']}".replace(" ", "_").replace("/", "_")
    audio_url = fetcher.download_audio(
        f"{item['artist_name']} - {item['track_name']}",
        safe_name,
        target_duration=item.get("duration"),
    )
    if "--require-audio" in args and not audio_url:
        return failure(
            "audio_unavailable",
            f"找到了《{item['track_name']}》的歌词，但未能下载到本地音频文件（请检查网络或 yt-dlp 环境），本次未存入无音频的半成品。",
        )
    actual_dur = probe_mp3_duration(audio_url)
    item_dur = item.get("duration")
    if actual_dur and matches and (not isinstance(item_dur, (int, float)) or abs(float(item_dur) - actual_dur) > 6.0):
        synced_Pool = [
            m for m in matches
            if m.get("synced_lyrics") and isinstance(m.get("duration"), (int, float))
        ]
        if synced_Pool:
            best_match = min(synced_Pool, key=lambda m: abs(float(m["duration"]) - actual_dur))
            if abs(float(best_match["duration"]) - actual_dur) <= 4.5:
                item = best_match

    lyrics = item.get("synced_lyrics") or item.get("plain_lyrics") or ""
    analysis = analyzer.analyze_song(lyrics, use_ai=use_ai)

    try:
        lib_mgr = LibraryManager(MEDIA_DIR)
        sid = lib_mgr.add_song(
            title=item["track_name"],
            artist=item["artist_name"],
            album=item.get("album_name") or "Single",
            duration=item.get("duration") or 240,
            raw_lyrics=lyrics,
            analysis=analysis,
            audio_url=audio_url,
        )
    except OSError:
        traceback.print_exc()
        return failure("library_write", "曲库写入失败。请检查曲库目录的写入权限后重试。")
    return {
        "ok": True,
        "song_id": sid,
        "title": item["track_name"],
        "artist": item["artist_name"],
    }


def main():
    # Diagnostic output belongs on stderr; the app consumes one JSON reply.
    with redirect_stdout(sys.stderr):
        try:
            result = run(sys.argv[1:])
        except Exception:
            traceback.print_exc()
            result = failure("internal", "搜歌助手未能完成处理。请重试。")
    print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8", errors="backslashreplace")
    main()
