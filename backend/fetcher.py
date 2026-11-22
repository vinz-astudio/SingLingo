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

    @staticmethod
    def _score_audio_candidate(entry, target_duration=None):
        """Rank YouTube audio candidates by official-audio signals and LRCLIB duration match."""
        if not isinstance(entry, dict):
            return -1e9
        title = (entry.get("title") or "").casefold()
        channel = (entry.get("channel") or entry.get("uploader") or "").casefold()
        dur = entry.get("duration")
        score = 0.0
        if "topic" in channel or "official audio" in title or "provided to youtube" in (entry.get("description") or "").casefold():
            score += 60.0
        if "audio" in title:
            score += 15.0
        for bad in ("music video", "official video", "mv", "live", "concert", "cover", "remix", "slowed", "reverb", "sped up", "karaoke", "instrumental", "reaction", "lyric video", "lyrics"):
            if bad in title:
                score -= 80.0
        if target_duration and isinstance(dur, (int, float)) and dur > 0:
            diff = abs(float(dur) - float(target_duration))
            if diff <= 2.5:
                score += 100.0 - diff * 5.0
            elif diff <= 5.0:
                score += 50.0 - diff * 4.0
            else:
                score -= diff * 4.0
        return score

    def download_audio(self, search_query, song_id, target_duration=None):
        """
        Download YouTube audio using yt-dlp to media/{song_id}.mp3,
        preferring official/Topic audio matching LRCLIB duration.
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
            "socket_timeout": 15,
            "retries": 1,
            "fragment_retries": 1,
            "nopart": True,
            "outtmpl": out_template,
            "postprocessors": [{
                "key": "FFmpegExtractAudio",
                "preferredcodec": "mp3",
                "preferredquality": "192",
            }],
            "postprocessor_args": ["-y"],
        }

        try:
            search_opts = {
                "quiet": True,
                "noplaylist": True,
                "extract_flat": "in_playlist",
                "socket_timeout": 10,
                "retries": 1,
            }
            candidate_urls = []
            with yt_dlp.YoutubeDL(search_opts) as s_ydl:
                info = s_ydl.extract_info(f"ytsearch6:{search_query} official audio", download=False)
                entries = (info or {}).get("entries") or []
                if entries:
                    ranked = sorted(
                        entries,
                        key=lambda e: self._score_audio_candidate(e, target_duration),
                        reverse=True,
                    )
                    for cand in ranked[:3]:
                        u = cand.get("url") or cand.get("webpage_url")
                        if u and len(u) == 11 and "/" not in u:
                            u = f"https://www.youtube.com/watch?v={u}"
                        if u and u not in candidate_urls:
                            candidate_urls.append(u)

            if not candidate_urls:
                candidate_urls = [f"ytsearch1:{search_query} official audio"]

            for target in candidate_urls:
                try:
                    with yt_dlp.YoutubeDL(ydl_opts) as ydl:
                        print(f"Downloading audio with yt-dlp target: {target}")
                        ydl.download([target])
                    if os.path.exists(target_mp3):
                        return f"/media/{song_id}.mp3"
                except Exception as cand_err:
                    print(f"Candidate {target} failed: {cand_err}")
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
