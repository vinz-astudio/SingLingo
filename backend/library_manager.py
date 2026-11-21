import os
import json
import tempfile
import uuid

class LibraryManager:
    def __init__(self, media_dir):
        self.media_dir = media_dir
        self.lib_file = os.path.join(self.media_dir, "library.json")
        self.vocab_file = os.path.join(self.media_dir, "user_vocab.json")
        self.songs = {}
        self.vocab = {}
        self._load()

    def _load(self):
        if os.path.exists(self.lib_file):
            try:
                with open(self.lib_file, "r", encoding="utf-8") as f:
                    self.songs = json.load(f)
            except Exception as e:
                print(f"Error loading library: {e}")
                self.songs = {}

        if os.path.exists(self.vocab_file):
            try:
                with open(self.vocab_file, "r", encoding="utf-8") as f:
                    self.vocab = json.load(f)
            except Exception as e:
                self.vocab = {}

    def _save_songs(self):
        temporary = None
        try:
            with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=self.media_dir, delete=False) as f:
                temporary = f.name
                json.dump(self.songs, f, ensure_ascii=False, indent=2)
            os.replace(temporary, self.lib_file)
        finally:
            if temporary and os.path.exists(temporary):
                os.unlink(temporary)

    def _save_vocab(self):
        with open(self.vocab_file, "w", encoding="utf-8") as f:
            json.dump(self.vocab, f, ensure_ascii=False, indent=2)

    @staticmethod
    def _cefr_to_ielts(difficulty_tier):
        mapping = {
            "C1 冲刺": "雅思 7.5–8.5",
            "B2-C1 进阶": "雅思 6.5–7.5",
            "B1-B2 巩固": "雅思 5.5–6.5",
            "A2-B1 基础": "雅思 4.5–5.5",
        }
        return mapping.get(difficulty_tier, "雅思 5.5–6.5")

    def list_songs(self):
        """Return summary list for song selection."""
        summary = []
        for sid, s in self.songs.items():
            metrics = s.get("analysis", {}).get("metrics", {})
            tier = metrics.get("difficulty_tier", "未知")
            summary.append({
                "id": sid,
                "title": s.get("title"),
                "artist": s.get("artist"),
                "album": s.get("album"),
                "duration": s.get("duration"),
                "audio_url": s.get("audio_url"),
                "grammar_focus": s.get("grammar_focus", ""),
                "grammar_note": s.get("grammar_note", ""),
                "difficulty_tier": tier,
                "ielts_band": s.get("ielts_band") or self._cefr_to_ielts(tier),
                "tier_badge": metrics.get("tier_badge", "blue"),
                "ttr": metrics.get("ttr", 0),
                "target_ratio": metrics.get("target_ratio", 0),
                "b2_count": metrics.get("levels_count", {}).get("B2", 0),
                "c1_count": metrics.get("levels_count", {}).get("C1", 0),
                "total_words": metrics.get("total_content_words", 0),
                "target_preview": [w["word"] for w in s.get("analysis", {}).get("target_vocab", [])[:8]]
            })
        # Sort by C1 count then B2 count descending
        summary.sort(key=lambda x: (x["c1_count"], x["b2_count"]), reverse=True)
        return summary

    def get_song(self, song_id):
        song = self.songs.get(song_id)
        if song and not song.get("ielts_band"):
            tier = song.get("analysis", {}).get("metrics", {}).get("difficulty_tier", "")
            song["ielts_band"] = self._cefr_to_ielts(tier)
        return song

    def add_song(self, title, artist, album, duration, raw_lyrics, analysis, audio_url):
        song_id = str(uuid.uuid5(uuid.NAMESPACE_DNS, f"{title}_{artist}")).replace("-", "")[:12]
        self.songs[song_id] = {
            "id": song_id,
            "title": title,
            "artist": artist,
            "album": album,
            "duration": duration,
            "audio_url": audio_url,
            "raw_lyrics": raw_lyrics,
            "analysis": analysis
        }
        self._save_songs()
        return song_id

    def add_vocab(self, word, lemma, cefr, definition, phonetic, context_sentence, song_title, timestamp):
        key = lemma.lower()
        self.vocab[key] = {
            "word": word,
            "lemma": lemma,
            "cefr": cefr,
            "definition": definition,
            "phonetic": phonetic,
            "context_sentence": context_sentence,
            "song_title": song_title,
            "timestamp": timestamp,
            "added_at": str(os.path.getmtime(self.vocab_file) if os.path.exists(self.vocab_file) else 0)
        }
        self._save_vocab()
        return self.vocab[key]

    def remove_vocab(self, lemma):
        key = lemma.lower()
        if key in self.vocab:
            del self.vocab[key]
            self._save_vocab()
            return True
        return False

    def list_vocab(self):
        return list(self.vocab.values())

    def export_anki_csv(self):
        """Export vocab as Anki-compatible TSV format."""
        lines = ["Word\tCEFR\tPhonetic\tDefinition\tContext Sentence\tSong Title"]
        for v in self.vocab.values():
            w = v.get("word", "")
            c = v.get("cefr", "")
            p = v.get("phonetic", "")
            d = v.get("definition", "").replace("\t", " ")
            s = v.get("context_sentence", "").replace("\t", " ")
            t = v.get("song_title", "")
            lines.append(f"{w}\t{c}\t{p}\t{d}\t{s}\t{t}")
        return "\n".join(lines)
