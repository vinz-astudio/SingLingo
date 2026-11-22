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
from fetcher import MediaFetcher
from library_manager import LibraryManager


def find_track(fetcher, query):
    artist, separator, title = query.partition(" - ")
    results = fetcher.search_lyrics(
        query,
        artist=artist.strip() if separator else None,
        title=title.strip() if separator else None,
        raise_on_error=True,
    )
    if not results:
        return None
    if not separator or not artist.strip() or not title.strip():
        return max(results, key=lambda item: bool(item.get("synced_lyrics")), default=None)
    artist_cf, title_cf = artist.strip().casefold(), title.strip().casefold()
    exact = [
        item for item in results
        if (item.get("artist_name") or "").strip().casefold() == artist_cf
        and (item.get("track_name") or "").strip().casefold() == title_cf
    ]
    if exact:
        return max(exact, key=lambda item: bool(item.get("synced_lyrics")), default=None)
    fuzzy = [
        item for item in results
        if re.search(rf"\b{re.escape(artist_cf)}\b", (item.get("artist_name") or "").casefold())
        and re.search(rf"\b{re.escape(title_cf)}\b", (item.get("track_name") or "").casefold())
    ]
    return max(fuzzy, key=lambda item: bool(item.get("synced_lyrics")), default=None)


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
    query = " ".join(arg for arg in args if arg not in {"--no-ai", "--search-only"}).strip()
    if not query:
        return failure("missing_query", "请输入歌名或歌手。")

    fetcher = MediaFetcher(MEDIA_DIR)
    try:
        if "--search-only" in args:
            return {"ok": True, "matches": search_candidates(fetcher, query)}
        item = find_track(fetcher, query)
    except (OSError, ValueError, AttributeError, TypeError):
        traceback.print_exc()
        return failure("lyrics_service", "暂时无法从歌词服务获取歌曲。请检查网络后重试。")
    if not item:
        return failure("not_found", "歌词服务没有找到这首歌。请核对歌名和歌手。")

    lyrics = item.get("synced_lyrics") or item.get("plain_lyrics") or ""
    use_ai = "--no-ai" not in args
    if use_ai:
        # Keep per-line vocal checks on the lightweight model. Song import does
        # not need to start the dialogue model again for each lyric line.
        os.environ["SINGO_MODEL_DIR"] = os.path.join(BASE_DIR, "backend", "models", "qwen2.5-0.5b")
    try:
        analyzer = CEFRAnalyzer()
    except (OSError, ImportError):
        traceback.print_exc()
        return failure("analysis_setup", "本机的英语分析组件无法加载。请运行项目中的 setup_env.bat 后重试入库。")
    analysis = analyzer.analyze_song(lyrics, use_ai=use_ai)

    safe_name = f"{item['artist_name']}_{item['track_name']}".replace(" ", "_").replace("/", "_")
    audio_url = fetcher.download_audio(
        f"{item['artist_name']} - {item['track_name']}",
        safe_name,
        target_duration=item.get("duration"),
    )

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
