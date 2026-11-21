import os
import urllib.request
import urllib.parse
import json
import sys

LRCLIB_SEARCH_URL = "https://lrclib.net/api/search"
LRCLIB_GET_URL = "https://lrclib.net/api/get"

class MediaFetcher:
    def __init__(self, media_dir):
        self.media_dir = media_dir
        os.makedirs(self.media_dir, exist_ok=True)

    def search_lyrics(self, query, *, artist=None, title=None, raise_on_error=False):
        """Search tracks with lyrics on LRCLIB."""
        params = {"artist_name": artist, "track_name": title} if artist and title else {"q": query}
        url = f"{LRCLIB_SEARCH_URL}?{urllib.parse.urlencode(params)}"
        req = urllib.request.Request(url, headers={
            "User-Agent": "SingLingo/1.0 (https://github.com/vinz-astudio/SingLingo)"
        })
        try:
            with urllib.request.urlopen(req, timeout=10) as resp:
                data = json.loads(resp.read().decode("utf-8"))
                if not isinstance(data, list):
                    raise ValueError("LRCLIB returned an unexpected response format")
                # Filter items that have at least some lyrics
                results = []
                for item in data:
                    has_synced = bool(item.get("syncedLyrics"))
                    has_plain = bool(item.get("plainLyrics"))
                    if has_synced or has_plain:
                        results.append({
                            "id": item.get("id"),
                            "track_name": item.get("trackName"),
                            "artist_name": item.get("artistName"),
                            "album_name": item.get("albumName"),
                            "duration": item.get("duration"),
                            "has_synced": has_synced,
                            "synced_lyrics": item.get("syncedLyrics"),
                            "plain_lyrics": item.get("plainLyrics")
                        })
                return results
        except Exception as e:
            if raise_on_error:
                raise
            print(f"Error querying LRCLIB: {e}", file=sys.stderr)
            return []

    def download_audio(self, search_query, song_id):
        """
        Download YouTube audio using yt-dlp to media/{song_id}.mp3
        Returns the relative path to the mp3.
        """
        out_template = os.path.join(self.media_dir, f"{song_id}.%(ext)s")
        target_mp3 = os.path.join(self.media_dir, f"{song_id}.mp3")

        if os.path.exists(target_mp3) and os.path.getsize(target_mp3) > 10000:
            print(f"Audio already exists for {song_id}")
            return f"/media/{song_id}.mp3"

        try:
            import yt_dlp
        except ImportError as error:
            print(f"Audio downloader unavailable: {error}", file=sys.stderr)
            return None

        ydl_opts = {
            "format": "bestaudio[ext=m4a]/bestaudio/best",
            "noplaylist": True,
            "quiet": True,
            "outtmpl": out_template,
            "postprocessors": [{
                "key": "FFmpegExtractAudio",
                "preferredcodec": "mp3",
                "preferredquality": "192",
            }],
        }

        try:
            with yt_dlp.YoutubeDL(ydl_opts) as ydl:
                query = f"ytsearch1:{search_query} official audio"
                print(f"Downloading audio with yt-dlp query: {query}")
                ydl.download([query])

            if os.path.exists(target_mp3):
                return f"/media/{song_id}.mp3"
        except Exception as e:
            print(f"yt-dlp download failed: {e}")
            # Try fallback search without 'official audio'
            try:
                with yt_dlp.YoutubeDL(ydl_opts) as ydl:
                    ydl.download([f"ytsearch1:{search_query}"])
                if os.path.exists(target_mp3):
                    return f"/media/{song_id}.mp3"
            except Exception as e2:
                print(f"Fallback download also failed: {e2}")

        return None
