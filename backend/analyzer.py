import os
import json
import re
from dataclasses import dataclass

DATA_DIR = os.path.join(os.path.dirname(__file__), "data")

ONOMATOPOEIA_WORDS = {
    "oh", "ooh", "oooh", "ah", "ahh", "eh", "uh", "um", "mm", "mmm", "hmm",
    "yeah", "yea", "yah", "ya", "yep", "nah", "na", "la", "da", "do", "ba",
    "sha", "shu", "shh", "whoa", "woah", "wo", "hey", "ay", "ayy", "ayyy",
    "ha", "haha", "hehe", "uhh", "uh-huh", "mm-hmm", "ooh-la-la", "tra-la-la",
    "bam", "boom", "pow", "clap", "whoop", "woo", "whoo", "yoo", "yo",
}

STOP_WORDS = {
    "a", "an", "the", "and", "or", "but", "if", "while", "of", "at", "by", "for",
    "with", "about", "against", "between", "into", "through", "during", "before",
    "after", "above", "below", "to", "from", "up", "down", "in", "out", "on", "off",
    "over", "under", "again", "further", "then", "once", "here", "there", "when",
    "where", "why", "how", "all", "any", "both", "each", "few", "more", "most",
    "other", "some", "such", "no", "nor", "not", "only", "own", "same", "so",
    "than", "too", "very", "can", "will", "just", "don", "should", "now", "i",
    "me", "my", "myself", "we", "our", "ours", "ourselves", "you", "your", "yours",
    "yourself", "yourselves", "he", "him", "his", "himself", "she", "her", "hers",
    "herself", "it", "its", "itself", "they", "them", "their", "theirs", "themselves",
    "what", "which", "who", "whom", "this", "that", "these", "those", "am", "is",
    "are", "was", "were", "be", "been", "being", "have", "has", "had", "having",
    "do", "does", "did", "doing", "would", "could", "ought", "im", "youre", "hes",
    "shes", "its", "were", "theyre", "ive", "youve", "weve", "theyve", "id", "youd",
    "hed", "shed", "wed", "theyd", "ill", "youll", "hell", "shell", "well", "theyll",
    "isnt", "arent", "wasnt", "werent", "hasnt", "havent", "hadnt", "doesnt", "dont",
    "didnt", "wont", "wouldnt", "shant", "shouldnt", "cant", "cannot", "couldnt",
    "mustnt", "lets", "thats", "whos", "whats", "heres", "theres", "whens", "wheres",
    "whys", "hows", "'s", "'re", "'ve", "'ll", "'d", "'m", "n't",
}

IRREGULAR_LEMMAS = {
    "went": "go", "gone": "go", "goes": "go", "going": "go",
    "saw": "see", "seen": "see", "came": "come", "taken": "take", "took": "take",
    "knew": "know", "known": "know", "thought": "think", "told": "tell",
    "found": "find", "gave": "give", "given": "give", "left": "leave",
    "felt": "feel", "kept": "keep", "held": "hold", "wrote": "write", "written": "write",
    "stood": "stand", "heard": "hear", "meant": "mean", "met": "meet",
    "ran": "run", "paid": "pay", "sat": "sit", "spoke": "speak", "spoken": "speak",
    "lay": "lie", "lain": "lie", "led": "lead", "understood": "understand",
    "lost": "lose", "caught": "catch", "began": "begin", "begun": "begin",
    "broke": "break", "broken": "break", "brought": "bring", "built": "build",
    "bought": "buy", "chose": "choose", "chosen": "choose", "fell": "fall", "fallen": "fall",
    "flew": "fly", "flown": "fly", "forgot": "forget", "forgotten": "forget",
    "got": "get", "gotten": "get", "grew": "grow", "grown": "grow", "hid": "hide",
    "hidden": "hide", "sang": "sing", "sung": "sing", "slept": "sleep",
    "taught": "teach", "threw": "throw", "thrown": "throw", "wore": "wear", "worn": "wear",
    "won": "win", "children": "child", "men": "man", "women": "woman", "lives": "life",
}

TOKEN_RE = re.compile(r"[A-Za-z]+(?:'[A-Za-z]+)?|[^A-Za-z\s]+")


@dataclass
class _FallbackToken:
    text: str
    lemma_: str
    pos_: str
    is_alpha: bool
    is_stop: bool


def normalize_vocalization(word: str) -> str:
    """Collapse 3+ repeated trailing/inner letters for stretched singing vocalizations."""
    return re.sub(r"(.)\1{2,}", r"\1\1", word.lower().strip())


def is_onomatopoeia(word: str) -> bool:
    """Detect singing vocalizations, filler interjections, and onomatopoeia."""
    low = word.lower().strip()
    norm = normalize_vocalization(low)
    if low in ONOMATOPOEIA_WORDS or norm in ONOMATOPOEIA_WORDS:
        return True
    parts = [p for p in re.split(r"[-']", norm) if p]
    if len(parts) >= 2 and all(p in ONOMATOPOEIA_WORDS for p in parts):
        return True
    return False


def clean_lyric_line(text: str) -> str:
    """Strip LRC stage/section metadata like [Chorus], [Verse 1] and normalize spacing."""
    cleaned = re.sub(r"\[(?:verse|chorus|bridge|intro|outro|pre-chorus|hook|instrumental)[^\]]*\]", "", text, flags=re.I)
    return re.sub(r"\s+", " ", cleaned).strip()


class CEFRAnalyzer:
    def __init__(self, use_spacy=False):
        self.nlp = None
        self.words_db = {}
        self.phrases_db = []
        self._load_databases()
        if use_spacy:
            try:
                import spacy
                pipeline = "en_core_web_lg" if spacy.util.is_package("en_core_web_lg") else (
                    "en_core_web_sm" if spacy.util.is_package("en_core_web_sm") else None
                )
                if pipeline:
                    self.nlp = spacy.load(pipeline, disable=["ner"])
            except Exception:
                self.nlp = None

    def _guess_lemma(self, word: str) -> str:
        w = word.lower().strip("'")
        if not w:
            return w
        if w in self.words_db:
            return w
        if w in IRREGULAR_LEMMAS:
            return IRREGULAR_LEMMAS[w]
        if w.endswith("ies") and len(w) > 4 and (w[:-3] + "y") in self.words_db:
            return w[:-3] + "y"
        if w.endswith("ied") and len(w) > 4 and (w[:-3] + "y") in self.words_db:
            return w[:-3] + "y"
        if w.endswith("ing") and len(w) > 5:
            stem = w[:-3]
            if stem in self.words_db:
                return stem
            if (stem + "e") in self.words_db:
                return stem + "e"
            if len(stem) >= 3 and stem[-1] == stem[-2] and stem[:-1] in self.words_db:
                return stem[:-1]
        if w.endswith("ed") and len(w) > 4:
            stem = w[:-2]
            if stem in self.words_db:
                return stem
            if w[:-1] in self.words_db:
                return w[:-1]
            if len(stem) >= 3 and stem[-1] == stem[-2] and stem[:-1] in self.words_db:
                return stem[:-1]
        if w.endswith("es") and len(w) > 4 and w[:-2] in self.words_db:
            return w[:-2]
        if w.endswith("s") and len(w) > 3 and not w.endswith("ss") and w[:-1] in self.words_db:
            return w[:-1]
        return w

    def _tokenize(self, text: str):
        if self.nlp is not None:
            return self.nlp(text)
        out = []
        for raw in TOKEN_RE.findall(text):
            alpha_clean = raw.replace("'", "")
            is_alpha = alpha_clean.isalpha()
            if not is_alpha:
                out.append(_FallbackToken(raw, raw.lower(), "PUNCT", False, False))
                continue
            low = raw.lower()
            if "'" in low:
                base, suffix = low.split("'", 1)
                if base and suffix in ("s", "re", "ve", "ll", "d", "m", "t"):
                    if base.endswith("n") and suffix == "t" and len(base) > 1:
                        v_base = base[:-1]
                        out.append(_FallbackToken(raw[:len(v_base)], self._guess_lemma(v_base), "AUX", True, True))
                        out.append(_FallbackToken(raw[len(v_base):], "not", "PART", False, True))
                        continue
                    lem = self._guess_lemma(base)
                    entry = self.words_db.get(lem)
                    pos = (entry.get("pos") or "WORD").upper() if entry else "WORD"
                    out.append(_FallbackToken(raw[:len(base)], lem, pos, True, base in STOP_WORDS or lem in STOP_WORDS))
                    out.append(_FallbackToken("'" + suffix, "'" + suffix, "PART", False, True))
                    continue
            lem = self._guess_lemma(low)
            entry = self.words_db.get(lem) or self.words_db.get(low)
            pos = (entry.get("pos") or "WORD").upper() if entry else "WORD"
            is_stop = (low in STOP_WORDS) or (lem in STOP_WORDS)
            out.append(_FallbackToken(raw, lem, pos, True, is_stop))
        return out

    def _load_databases(self):
        plus_dir = os.path.join(os.path.dirname(os.path.dirname(__file__)), "addons", "plus_pack")
        vocab_candidates = [
            os.path.join(plus_dir, "oxford_5000.json"),
            os.path.join(DATA_DIR, "oxford_5000.json"),
            os.path.join(DATA_DIR, "cefr_vocab.json"),
        ]
        for v_path in vocab_candidates:
            if not os.path.exists(v_path):
                continue
            with open(v_path, "r", encoding="utf-8") as f:
                raw = json.load(f)
                entries = raw.values() if isinstance(raw, dict) else raw
                for item in entries:
                    if not isinstance(item, dict):
                        continue
                    w = item.get("word", "").strip().lower()
                    if w and w not in self.words_db:
                        self.words_db[w] = {
                            "word": w,
                            "cefr": item.get("cefr", "").strip().upper(),
                            "pos": item.get("type", ""),
                            "phonetic": item.get("phon_n_am") or item.get("phon_br") or "",
                            "definition": item.get("definition", ""),
                            "example": item.get("example", ""),
                        }
            if self.words_db:
                break

        phrase_candidates = [
            os.path.join(plus_dir, "oxford_phrases.json"),
            os.path.join(DATA_DIR, "oxford_phrases.json"),
            os.path.join(DATA_DIR, "cefr_phrases.json"),
        ]
        for p_path in phrase_candidates:
            if os.path.exists(p_path):
                with open(p_path, "r", encoding="utf-8") as f:
                    self.phrases_db = json.load(f)
                break

    def lookup_word(self, token_text, lemma):
        t_low = token_text.lower()
        l_low = lemma.lower()
        return self.words_db.get(l_low) or self.words_db.get(t_low)

    def parse_lrc(self, lrc_text):
        """Parse LRC text into structured timestamps and lyrics."""
        lines = []
        pattern = re.compile(r"\[(\d{2}):(\d{2}(?:\.\d{1,3})?)\](.*)")
        for line in lrc_text.splitlines():
            line = line.strip()
            match = pattern.match(line)
            if match:
                minutes = int(match.group(1))
                seconds = float(match.group(2))
                time_sec = round(minutes * 60 + seconds, 2)
                text = clean_lyric_line(match.group(3).strip())
                if text:
                    lines.append({"time": time_sec, "text": text})
        return lines

    def analyze_song(self, raw_lyrics, synced_lines=None, use_ai=True):
        if not synced_lines and raw_lyrics:
            synced_lines = self.parse_lrc(raw_lyrics)
            if not synced_lines:
                synced_lines = [{"time": i * 4.0, "text": l.strip()} for i, l in enumerate(raw_lyrics.splitlines()) if l.strip()]

        full_text = "\n".join(item["text"] for item in synced_lines)
        doc = self._tokenize(full_text)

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

        annotated_lines = []
        for line_item in synced_lines:
            line_text = line_item["text"]
            time_val = line_item["time"]
            line_doc = self._tokenize(line_text)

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
                        "type": "onomatopoeia",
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
                    "type": "word",
                }
                annotated_tokens.append(tok_info)

                if is_target:
                    cloze_tokens.append({
                        "text": w_raw,
                        "lemma": w_lem,
                        "is_blank": True,
                        "hint": lookup.get("definition", "")[:40] + "..." if lookup and lookup.get("definition") else token.pos_,
                        "type": "blank",
                    })
                    has_target_cloze = True
                else:
                    cloze_tokens.append({
                        "text": w_raw,
                        "is_blank": False,
                        "type": "word",
                    })

            annotated_lines.append({
                "time": time_val,
                "raw_text": line_text,
                "tokens": annotated_tokens,
                "cloze_tokens": cloze_tokens,
                "has_target": has_target_cloze,
            })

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
                "tier_badge": tier_badge,
            },
            "target_vocab": list(target_vocab_map.values()),
            "detected_phrases": detected_phrases[:10],
            "lines": annotated_lines,
        }
