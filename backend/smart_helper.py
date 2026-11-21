import re

CONTRACTIONS = [
    (r"\bI'd\b", "I'd = I would (过去习惯/虚拟) 或 I had (过去完成)"),
    (r"\byou'd\b", "you'd = you had (如 you'd settled down) 或 you would"),
    (r"\b(?:he|she|it|they|we)'d\b", "'d = would 或 had"),
    (r"\b\w+'ll\b", "'ll = will (一般将来时缩读)"),
    (r"\bI've\b|\byou've\b|\bwe've\b|\bthey've\b", "'ve = have (现在完成时)"),
    (r"\bgonna\b", "gonna = going to (口语连读)"),
    (r"\bwanna\b", "wanna = want to (口语连读)"),
    (r"\bgotta\b", "gotta = (have) got to (口语连读)"),
    (r"\bain't\b", "ain't = am/is/are not 或 have/has not (非正式口语)"),
    (r"\bcause\b|\b'cause\b", "'cause = because (口语省音)"),
]


def explain_line_fast(line_dict, grammar_focus="", grammar_note=""):
    """Instant, zero-hallucination breakdown of contractions, target words, and grammar."""
    raw_text = line_dict.get("raw_text", "")
    notes = []

    # 1. Detect spoken contractions / reductions
    found_contractions = []
    for pat, desc in CONTRACTIONS:
        if re.search(pat, raw_text, re.IGNORECASE):
            found_contractions.append(desc)
    if found_contractions:
        notes.append("🗣 口语缩略: " + "；".join(found_contractions[:2]))

    # 2. Highlight B2/C1 words in this line
    hi_words = []
    for tok in line_dict.get("tokens", []):
        cefr = tok.get("cefr", "")
        if cefr in ("C1", "B2") and tok.get("text"):
            hi_words.append(f"{tok['text']} ({cefr})")
    if hi_words:
        notes.append("📘 进阶词: " + "、".join(dict.fromkeys(hi_words)))

    # 3. Song grammar focus
    if grammar_focus:
        notes.append(f"🎯 语法核心: {grammar_focus}")

    if not notes:
        notes.append("本句为日常高频基础表达，可重点跟读节奏与连读。")

    return "\n".join(notes)


def recommend_songs(all_songs, study_data):
    """Recommend top songs for B1-B2 -> C1 progression based on play history & CEFR profile."""
    song_stats = study_data.get("songs", {})
    scored = []

    for s in all_songs:
        sid = s.get("id")
        plays = song_stats.get(sid, {}).get("plays", 0)
        tier = s.get("difficulty_tier", "")
        band = s.get("ielts_band", "")
        gf = s.get("grammar_focus", "")

        score = 0
        reasons = []

        if "B2-C1" in tier or "6.5" in band:
            score += 30
            reasons.append("最契合 B1-B2 进阶区")
        elif "C1" in tier or "7.5" in band:
            score += 25
            reasons.append("C1 高阶词汇冲刺")
        elif "B1-B2" in tier or "5.5" in band:
            score += 18
            reasons.append("B1-B2 巩固热身")
        else:
            score += 10
            reasons.append("基础慢速磨耳朵")

        if gf:
            score += 12
            reasons.append(f"练{gf.split('(')[0].strip()}")

        if plays == 0:
            score += 20
            reasons.append("尚未听过")
        else:
            score -= min(15, plays * 3)

        scored.append((score, s, " · ".join(reasons)))

    scored.sort(key=lambda x: x[0], reverse=True)
    return [(s, reason) for _, s, reason in scored]
