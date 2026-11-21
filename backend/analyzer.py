import os
import json
import re
from collections import Counter

DATA_DIR = os.path.join(os.path.dirname(__file__), "data")

ONOMATOPOEIA_WORDS = {
    "oh", "ooh", "oooh", "ah", "ahh", "eh", "uh", "um", "mm", "mmm", "hmm",
    "yeah", "yea", "yah", "ya", "yep", "nah", "na", "la", "da", "do", "ba",
    "sha", "shu", "shh", "whoa", "woah", "wo", "hey", "ay", "ayy", "ayyy",
    "ha", "haha", "hehe", "uhh", "uh-huh", "mm-hmm", "ooh-la-la", "tra-la-la",
    "bam", "boom", "pow", "clap", "whoop", "woo", "whoo", "yoo", "yo",
}


def normalize_vocalization(word: str) -> str:
    """Collapse 3+ repeated trailing/inner letters for stretched singing vocalizations."""
    w = re.sub(r"(.)\1{2,}", r"\1\1", word.lower().strip())
    return w


def is_onomatopoeia(word: str) -> bool:
    """Detect singing vocalizations, filler interjections, and onomatopoeia."""
    low = word.lower().strip()
    norm = normalize_vocalization(low)
    if low in ONOMATOPOEIA_WORDS or norm in ONOMATOPOEIA_WORDS:
        return True
    # Repeated hyphenated syllables like la-la-la, na-na-na, da-da
    parts = [p for p in re.split(r"[-']", norm) if p]
    if len(parts) >= 2 and all(p in ONOMATOPOEIA_WORDS for p in parts):
        return True
    return False


def clean_lyric_line(text: str) -> str:
    """Strip LRC stage/section metadata like [Chorus], [Verse 1] and normalize spacing."""
    cleaned = re.sub(r"\[(?:verse|chorus|bridge|intro|outro|pre-chorus|hook|instrumental)[^\]]*\]", "", text, flags=re.I)
    return re.sub(r"\s+", " ", cleaned).strip()

class CEFRAnalyzer:
    def __init__(self):
        import spacy

        print("Initializing CEFR Analyzer...")
        pipeline = "en_core_web_lg" if spacy.util.is_package("en_core_web_lg") else "en_core_web_sm"
        self.nlp = spacy.load(pipeline, disable=["ner"])
        self.words_db = {}
        self.phrases_db = []
        self._load_databases()

    def _load_databases(self):
        # Load Oxford 5000
        ox_path = os.path.join(DATA_DIR, "oxford_5000.json")
        if os.path.exists(ox_path):
            with open(ox_path, "r", encoding="utf-8") as f:
                raw = json.load(f)
                # Structure: { "0": { "word": ..., "cefr": "b2", "definition": ..., "phon_n_am": ... } }
                for item in raw.values():
                    w = item.get("word", "").strip().lower()
                    if w and w not in self.words_db:
                        self.words_db[w] = {
                            "word": w,
                            "cefr": item.get("cefr", "").strip().upper(),
                            "pos": item.get("type", ""),
                            "phonetic": item.get("phon_n_am") or item.get("phon_br") or "",
                            "definition": item.get("definition", ""),
                            "example": item.get("example", "")
                        }
        print(f"Loaded {len(self.words_db)} lexical items from Oxford 5000.")

        # Load Oxford phrases
        phr_path = os.path.join(DATA_DIR, "oxford_phrases.json")
        if os.path.exists(phr_path):
            with open(phr_path, "r", encoding="utf-8") as f:
                self.phrases_db = json.load(f)
        print(f"Loaded {len(self.phrases_db)} phrases.")

    def lookup_word(self, token_text, lemma):
        t_low = token_text.lower()
        l_low = lemma.lower()
        # Direct match or lemma match
        entry = self.words_db.get(l_low) or self.words_db.get(t_low)
        if entry:
            return entry
        return None

    def parse_lrc(self, lrc_text):
        """Parse LRC text into structured timestamps and lyrics."""
        lines = []
        pattern = re.compile(r"\[(\d{2}):(\d{2}\.\d{2,3})\](.*)")
        for line in lrc_text.splitlines():
            line = line.strip()
            match = pattern.match(line)
            if match:
                minutes = int(match.group(1))
                seconds = float(match.group(2))
                time_sec = round(minutes * 60 + seconds, 2)
                text = clean_lyric_line(match.group(3).strip())
                if text:  # Ignore empty lines
                    lines.append({"time": time_sec, "text": text})
        return lines

    def analyze_song(self, raw_lyrics, synced_lines=None, use_ai=True):
        """
        Analyze song lyrics:
        - CEFR breakdown (A1, A2, B1, B2, C1, UNLISTED)
        - Lexical diversity (TTR)
        - Extracted B2 & C1 target vocabulary with definitions
        - Token-level annotated synced lines for the player
        - Recommended level tag (e.g. 'B2-C1 进阶')
        """
        if not synced_lines and raw_lyrics:
            synced_lines = self.parse_lrc(raw_lyrics)
            if not synced_lines:
                # If no timestamps, treat each line with dummy time
                synced_lines = [{"time": i * 4.0, "text": l.strip()} for i, l in enumerate(raw_lyrics.splitlines()) if l.strip()]

        full_text = "\n".join(item["text"] for item in synced_lines)
        doc = self.nlp(full_text)

        # Lexical statistics (exclude onomatopoeia / vocalizations)
        tokens = [t for t in doc if t.is_alpha and not t.is_stop and not is_onomatopoeia(t.text)]
        lemmas = [t.lemma_.lower() for t in tokens]
        unique_lemmas = sorted(list(set(lemmas)))

        levels_count = {"A1": 0, "A2": 0, "B1": 0, "B2": 0, "C1": 0, "UNLISTED": 0}
        target_vocab_map = {}

        for lem in unique_lemmas:
            entry = self.lookup_word(lem, lem)
            if entry and entry["cefr"] in levels_count:
                lvl = entry["cefr"]
                levels_count[lvl] += 1
                if lvl in ("B2", "C1"):
                    target_vocab_map[lem] = entry
            else:
                levels_count["UNLISTED"] += 1

        total_content_words = len(tokens)
        total_unique = len(unique_lemmas)
        ttr = round(total_unique / total_content_words, 2) if total_content_words else 0

        b2_count = levels_count["B2"]
        c1_count = levels_count["C1"]
        target_ratio = round((b2_count + c1_count) / total_unique * 100, 1) if total_unique else 0

        # Determine overall pedagogy tier
        if c1_count >= 5 or (target_ratio >= 15.0 and c1_count >= 3):
            difficulty_tier = "C1 冲刺"
            tier_badge = "purple"
        elif target_ratio >= 10.0 or b2_count >= 8:
            difficulty_tier = "B2-C1 进阶"
            tier_badge = "blue"
        elif levels_count["B1"] + b2_count >= 10:
            difficulty_tier = "B1-B2 巩固"
            tier_badge = "emerald"
        else:
            difficulty_tier = "A2-B1 基础"
            tier_badge = "amber"

        # Line-by-line token annotation & Cloze generation
        annotated_lines = []
        for line_item in synced_lines:
            line_text = line_item["text"]
            time_val = line_item["time"]
            line_doc = self.nlp(line_text)

            annotated_tokens = []
            cloze_tokens = []
            has_target_cloze = False

            ai_vocals = set()
            if use_ai and any(t.is_alpha and not self.lookup_word(t.text, t.lemma_.lower()) and not is_onomatopoeia(t.text) for t in line_doc):
                try:
                    import ai_worker
                    if os.path.isdir(ai_worker.MODEL_DIR):
                        ai_res = ai_worker.handle_verify_vocals({"line": line_text})
                        ai_vocals = set(ai_res.get("vocals", []))
                except Exception:
                    pass

            for token in line_doc:
                w_raw = token.text
                w_lem = token.lemma_.lower()

                if not token.is_alpha:
                    annotated_tokens.append({"text": w_raw, "type": "punct"})
                    cloze_tokens.append({"text": w_raw, "type": "punct"})
                    continue

                if is_onomatopoeia(w_raw) or w_raw.lower() in ai_vocals:
                    annotated_tokens.append({
                        "text": normalize_vocalization(w_raw) if len(w_raw) > 4 else w_raw,
                        "lemma": normalize_vocalization(w_raw),
                        "cefr": "VOCAL",
                        "is_target": False,
                        "phonetic": "",
                        "definition": "拟声词 / 感叹哼唱词（烘托旋律与情绪，无实义）",
                        "pos": "INTJ",
                        "type": "onomatopoeia"
                    })
                    cloze_tokens.append({"text": w_raw, "type": "word", "is_blank": False})
                    continue

                lookup = self.lookup_word(w_raw, w_lem)
                cefr = lookup["cefr"] if lookup else ("ADVANCED" if not token.is_stop and len(w_raw) > 3 else "A1")
                is_target = cefr in ("B2", "C1") or (cefr == "ADVANCED" and not token.is_stop)

                tok_info = {
                    "text": w_raw,
                    "lemma": w_lem,
                    "cefr": cefr,
                    "is_target": is_target,
                    "phonetic": lookup.get("phonetic", "") if lookup else "",
                    "definition": lookup.get("definition", "") if lookup else "",
                    "pos": token.pos_,
                    "type": "word"
                }
                annotated_tokens.append(tok_info)

                # For cloze test: if target word, make it a blank
                if is_target:
                    cloze_tokens.append({
                        "text": w_raw,
                        "lemma": w_lem,
                        "is_blank": True,
                        "hint": lookup.get("definition", "")[:40] + "..." if lookup and lookup.get("definition") else token.pos_,
                        "type": "blank"
                    })
                    has_target_cloze = True
                else:
                    cloze_tokens.append({
                        "text": w_raw,
                        "is_blank": False,
                        "type": "word"
                    })

            annotated_lines.append({
                "time": time_val,
                "raw_text": line_text,
                "tokens": annotated_tokens,
                "cloze_tokens": cloze_tokens,
                "has_target": has_target_cloze
            })

        # Phrasal verbs check
        detected_phrases = []
        lower_full = full_text.lower()
        for p in self.phrases_db:
            phrase_str = p["phrase"]
            if phrase_str in lower_full:
                detected_phrases.append(p)

        return {
            "metrics": {
                "total_content_words": total_content_words,
                "unique_lemmas": total_unique,
                "ttr": ttr,
                "target_ratio": target_ratio,
                "levels_count": levels_count,
                "difficulty_tier": difficulty_tier,
                "tier_badge": tier_badge
            },
            "target_vocab": list(target_vocab_map.values()),
            "detected_phrases": detected_phrases[:10],
            "lines": annotated_lines
        }

if __name__ == "__main__":
    analyzer = CEFRAnalyzer()
    sample = """[00:10.00]Take me to church
[00:14.20]I'll worship like a dog at the shrine of your lies
[00:19.50]I'll tell you my sins and you can sharpen your knife
[00:24.00]Offer me that deathless death
[00:28.00]Good God, let me give you my life"""
    res = analyzer.analyze_song(sample)
    print("Tier:", res["metrics"]["difficulty_tier"])
    print("Target vocab:", [v["word"] for v in res["target_vocab"]])
