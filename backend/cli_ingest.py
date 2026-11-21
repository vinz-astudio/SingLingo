import os
import sys
import json

BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MEDIA_DIR = os.path.join(BASE_DIR, "media")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from analyzer import CEFRAnalyzer
from fetcher import MediaFetcher
from library_manager import LibraryManager


def main():
    if len(sys.argv) < 2:
        print(json.dumps({"ok": False, "error": "missing query"}))
        return

    args = [a for a in sys.argv[1:] if a != "--no-ai"]
    use_ai = "--no-ai" not in sys.argv[1:]
    query = " ".join(args).strip()
    fetcher = MediaFetcher(MEDIA_DIR)
    results = fetcher.search_lyrics(query)
    if not results:
        print(json.dumps({"ok": False, "error": f"未找到与 '{query}' 匹配的歌词"}, ensure_ascii=False))
        return

    item = results[0]
    lyrics = item.get("synced_lyrics") or item.get("plain_lyrics") or ""
    analyzer = CEFRAnalyzer()
    analysis = analyzer.analyze_song(lyrics, use_ai=use_ai)

    safe_name = f"{item['artist_name']}_{item['track_name']}".replace(" ", "_").replace("/", "_")
    audio_url = fetcher.download_audio(f"{item['artist_name']} - {item['track_name']}", safe_name)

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
    print(json.dumps({
        "ok": True,
        "song_id": sid,
        "title": item["track_name"],
        "artist": item["artist_name"],
    }, ensure_ascii=False))


if __name__ == "__main__":
    main()
