import os
import json
import time
import threading


class StudyTracker:
    """Lightweight local observation & automatic vocabulary/habit tracker (zero LLM overhead)."""

    def __init__(self, media_dir):
        self.log_path = os.path.join(media_dir, "study_log.json")
        self._lock = threading.Lock()
        self.data = {
            "words": {},   # lemma -> {word, lemma, count, last_seen, zh, phonetic, song}
            "songs": {},   # song_id -> {plays, last_played, loop_lines}
        }
        self._load()

    def _load(self):
        if os.path.exists(self.log_path):
            try:
                with open(self.log_path, "r", encoding="utf-8") as f:
                    loaded = json.load(f)
                    if isinstance(loaded, dict):
                        self.data["words"] = loaded.get("words", {})
                        self.data["songs"] = loaded.get("songs", {})
            except Exception:
                pass

    def _save(self):
        try:
            with open(self.log_path, "w", encoding="utf-8") as f:
                json.dump(self.data, f, ensure_ascii=False, indent=2)
        except Exception:
            pass

    def record_word_hover(self, word, lemma, zh="", phonetic="", song_title=""):
        key = (lemma or word or "").strip().lower()
        if not key or len(key) <= 1:
            return
        now = int(time.time())
        with self._lock:
            entry = self.data["words"].get(key, {
                "word": word,
                "lemma": key,
                "count": 0,
                "last_seen": now,
                "zh": zh,
                "phonetic": phonetic,
                "song": song_title,
            })
            entry["count"] = entry.get("count", 0) + 1
            entry["last_seen"] = now
            if zh:
                entry["zh"] = zh
            if phonetic:
                entry["phonetic"] = phonetic
            if song_title:
                entry["song"] = song_title
            self.data["words"][key] = entry
            self._save()

    def record_song_play(self, song_id):
        if not song_id:
            return
        now = int(time.time())
        with self._lock:
            s = self.data["songs"].get(song_id, {"plays": 0, "last_played": now, "loops": 0})
            s["plays"] = s.get("plays", 0) + 1
            s["last_played"] = now
            self.data["songs"][song_id] = s
            self._save()

    def record_sentence_loop(self, song_id):
        if not song_id:
            return
        with self._lock:
            s = self.data["songs"].get(song_id, {"plays": 0, "last_played": int(time.time()), "loops": 0})
            s["loops"] = s.get("loops", 0) + 1
            self.data["songs"][song_id] = s
            self._save()

    def get_recent_words(self, limit=15):
        with self._lock:
            items = list(self.data["words"].values())
        items.sort(key=lambda x: (x.get("count", 0), x.get("last_seen", 0)), reverse=True)
        return items[:limit]

    def get_gentle_reminder(self):
        """Return a short, non-intrusive reminder for words looked up >= 2 times."""
        with self._lock:
            items = [w for w in self.data["words"].values() if w.get("count", 0) >= 2]
        if not items:
            return ""
        items.sort(key=lambda x: (x.get("last_seen", 0), x.get("count", 0)), reverse=True)
        top = items[:3]
        parts = []
        for w in top:
            zh_short = (w.get("zh") or "").split("；")[0].split("，")[0][:12]
            parts.append(f"{w['word']}({zh_short})" if zh_short else w["word"])
        return "💡 常查词自动记录: " + " · ".join(parts)
