import importlib.util
import os
import sys
from pathlib import Path


BASE_DIR = Path(__file__).resolve().parent.parent
PLUS_PROVIDER_PATH = BASE_DIR / "addons" / "plus_pack" / "plus_provider.py"


class PlusPackMissingError(RuntimeError):
    """Raised when an online media provider operation requires the optional Plus Pack."""


def _load_plus_provider():
    if not PLUS_PROVIDER_PATH.is_file():
        return None
    spec = importlib.util.spec_from_file_location("singlingo_plus_provider", str(PLUS_PROVIDER_PATH))
    if not spec or not spec.loader:
        return None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class MediaFetcher:
    def __init__(self, media_dir):
        self.media_dir = media_dir
        os.makedirs(self.media_dir, exist_ok=True)

    @staticmethod
    def has_plus_pack():
        return PLUS_PROVIDER_PATH.is_file()

    def search_lyrics(self, query, *, artist=None, title=None, raise_on_error=False):
        """Search tracks with lyrics when the optional Plus Pack provider is installed."""
        provider = _load_plus_provider()
        if provider is None:
            if raise_on_error:
                raise PlusPackMissingError(
                    "当前为开源纯净版，未安装在线搜歌扩展包。请在「曲库」导入本地 MP3/LRC，或在「设置 → 扩展组件包」导入加强包。"
                )
            return []
        return provider.search_lyrics_lrclib(
            query,
            artist=artist,
            title=title,
            raise_on_error=raise_on_error,
        )

    @staticmethod
    def _score_audio_candidate(entry, target_duration=None):
        """Rank audio candidates by official-audio signals and duration match."""
        provider = _load_plus_provider()
        if provider is not None and hasattr(provider, "score_audio_candidate"):
            return provider.score_audio_candidate(entry, target_duration=target_duration)
        return 0.0

    def download_audio(self, search_query, song_id, target_duration=None):
        """Download track audio via the optional Plus Pack provider."""
        target_mp3 = os.path.join(self.media_dir, f"{song_id}.mp3")
        if os.path.exists(target_mp3) and os.path.getsize(target_mp3) > 10000:
            return f"/media/{song_id}.mp3"

        provider = _load_plus_provider()
        if provider is None:
            print("Plus Pack provider not installed; skipping online audio download.", file=sys.stderr)
            return None
        return provider.download_youtube_audio(
            self.media_dir,
            search_query,
            song_id,
            target_duration=target_duration,
        )
