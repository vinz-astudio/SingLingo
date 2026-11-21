import os
import json
import threading
import requests

DATA_DIR = os.path.join(os.path.dirname(__file__), "data")
CACHE_PATH = os.path.join(DATA_DIR, "dict_cache.json")


class DictionaryService:
    """Fetches and caches concise Chinese explanations, English definitions, and IPA phonetics."""

    def __init__(self, oxford_db=None):
        self.oxford_db = oxford_db or {}
        self._lock = threading.Lock()
        self._cache = {}
        self._load_cache()

    def _load_cache(self):
        if os.path.exists(CACHE_PATH):
            try:
                with open(CACHE_PATH, "r", encoding="utf-8") as f:
                    self._cache = json.load(f)
            except Exception as e:
                print(f"Error loading dict_cache.json: {e}")
                self._cache = {}

    def _save_cache(self):
        try:
            os.makedirs(DATA_DIR, exist_ok=True)
            with open(CACHE_PATH, "w", encoding="utf-8") as f:
                json.dump(self._cache, f, ensure_ascii=False, indent=2)
        except Exception as e:
            print(f"Error saving dict_cache.json: {e}")

    def _fetch_zh(self, term):
        """Fetch concise Chinese explanation from Youdao suggest API."""
        url = "https://dict.youdao.com/suggest"
        try:
            resp = requests.get(
                url,
                params={"q": term, "num": 1, "doctype": "json"},
                headers={"User-Agent": "Mozilla/5.0"},
                timeout=4,
            )
            if resp.status_code != 200:
                return ""
            data = resp.json()
            entries = data.get("data", {}).get("entries", [])
            if entries and entries[0].get("entry", "").lower() == term.lower():
                return entries[0].get("explain", "")
            if entries:
                return entries[0].get("explain", "")
        except Exception:
            pass
        return ""

    def _fetch_en_online(self, term):
        url = f"https://api.dictionaryapi.dev/api/v2/entries/en/{term}"
        try:
            resp = requests.get(url, headers={"User-Agent": "Mozilla/5.0"}, timeout=5)
            if resp.status_code != 200:
                return None
            entries = resp.json()
            if not isinstance(entries, list) or not entries:
                return None

            entry = entries[0]
            phonetic = entry.get("phonetic") or ""
            if not phonetic:
                for p in entry.get("phonetics", []):
                    if p.get("text"):
                        phonetic = p["text"]
                        break

            defs = []
            example = ""
            for meaning in entry.get("meanings", [])[:2]:
                pos = meaning.get("partOfSpeech", "")
                meaning_defs = meaning.get("definitions", [])
                if meaning_defs:
                    first_def = meaning_defs[0].get("definition", "")
                    if first_def:
                        prefix = f"({pos}) " if pos else ""
                        defs.append(f"{prefix}{first_def}")
                    if not example:
                        for d in meaning_defs:
                            if d.get("example"):
                                example = d["example"]
                                break

            if not defs:
                return None

            return {
                "word": entry.get("word", term),
                "phonetic": phonetic,
                "definition": " | ".join(defs),
                "example": example,
                "source": "FreeDictionaryAPI",
            }
        except Exception:
            return None

    def lookup(self, word, lemma=None):
        w_low = (word or "").strip().lower()
        l_low = (lemma or w_low).strip().lower()
        if not w_low:
            return None

        # 1. Check cache first (if it already has zh_explain, return immediately)
        with self._lock:
            cached = self._cache.get(l_low) or self._cache.get(w_low)
            if cached and cached.get("zh_explain") is not None:
                return cached

        # 2. Check Oxford 5000 local DB for English base
        ox = self.oxford_db.get(l_low) or self.oxford_db.get(w_low)
        base_entry = None
        if ox and ox.get("definition"):
            base_entry = {
                "word": ox.get("word", w_low),
                "cefr": ox.get("cefr", ""),
                "phonetic": ox.get("phonetic", ""),
                "definition": ox.get("definition", ""),
                "example": ox.get("example", ""),
                "source": "Oxford5000",
            }
        else:
            base_entry = self._fetch_en_online(l_low)
            if not base_entry and w_low != l_low:
                base_entry = self._fetch_en_online(w_low)

        # 3. Fetch concise Chinese explanation
        zh = self._fetch_zh(w_low)
        if not zh and l_low != w_low:
            zh = self._fetch_zh(l_low)

        if not base_entry and not zh:
            return None

        result = base_entry or {
            "word": w_low,
            "cefr": "",
            "phonetic": "",
            "definition": "",
            "example": "",
            "source": "YoudaoDict",
        }
        result["zh_explain"] = zh

        cache_key = l_low if (base_entry and base_entry.get("word") == l_low) else w_low
        with self._lock:
            self._cache[cache_key] = result
            self._save_cache()
        return result
