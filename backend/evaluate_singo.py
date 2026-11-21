"""Run live Singo model cases without accessing the user's library or downloading songs."""

import json
import os
import re
import sys
import time

from ai_worker import MODEL_DIR, handle_chat


CANDIDATES = ["Adele - Someone Like You", "Ed Sheeran - Perfect", "Passenger - Let Her Go"]
HISTORY = [{
    "question": "我还需要多几首B1水平的新歌，有推荐的吗？",
    "answer": "适合 B1 练习的歌曲：" + "、".join(CANDIDATES),
    "queries": CANDIDATES,
}]
CASES = [
    ("cefr_explanation", "你刚提的 B1 是按什么来分的？", None, {"history": HISTORY}),
    ("grammar_correction", "I look forward to hear from you. 哪儿不对，为什么？", None, {}),
    ("grammar_contrast", "Why did you write 'I wish I knew' instead of 'I wish I know'? Explain in Chinese.", None, {}),
    ("grammar_new_example", "用同一个结构说一个关于工作的例子。", None, {"history": [
        {"question": "为什么说 I wish I knew？", "answer": "wish 后用过去式表达与现实不符的愿望。"},
    ]}),
    ("lyric_current", "这里的 take 是什么意思？我看字典还是不懂。", None, {
        "line": "You can take my breath away", "reference": "take someone's breath away：让某人惊叹",
    }),
    ("lyric_explicit", "歌词里的 I heard that you settled down 怎么翻？settle down 为什么不能直译？", None, {}),
    ("lyric_metaphor", "这里的 light 是灯吗？", None, {"line": "You are the light in my darkest days"}),
    ("recommend_b1", HISTORY[0]["question"], {"name": "recommend_songs", "level": "B1", "fresh": True}, {}),
    ("recommend_followup", "给我换两首慢一点的，等级还是一样。", {
        "name": "recommend_songs", "level": "B1", "count": 2, "slow": True, "fresh": True,
    }, {"history": HISTORY, "candidates": CANDIDATES}),
    ("recommend_english", "One slow folk song at B1 for shadowing, please.", {
        "name": "recommend_songs", "level": "B1", "style": "folk", "count": 1, "slow": True,
    }, {}),
    ("search_title", "有没有办法把 Passenger 那首 Let Her Go 找出来？", {
        "name": "find_song", "query_contains": "Let Her Go",
    }, {}),
    ("search_clue", "有首歌我只记得一句 never mind I'll find someone like you，能认出来吗？", {
        "name": "find_song_by_lyric", "query_contains": "someone like you",
    }, {}),
    ("search_artist", "我想看看曲库能不能找到 Adele 的歌。", {
        "name": "find_song", "query_contains": "Adele",
    }, {}),
    ("save_all", "好，帮我弄进歌库吧。", {"name": "add_songs", "all": True}, {
        "history": HISTORY, "candidates": CANDIDATES,
    }),
    ("save_one", "只收第二首，另外两首先不动。", {"name": "add_songs", "selection": [2]}, {
        "history": HISTORY, "candidates": CANDIDATES,
    }),
    ("no_save", "先别加，我只是想知道 B1 是什么。", None, {"history": HISTORY, "candidates": CANDIDATES}),
    ("no_save_without_target", "先帮我加一下。", None, {}),
    ("status", "额，刚才那几首已经下载到本机了吗？", {"name": "library_status"}, {
        "history": HISTORY, "candidates": CANDIDATES,
    }),
    ("status_after_old_denial", "现在呢？", {"name": "library_status"}, {
        "history": [*HISTORY, {"question": "把刚才那几首加到曲库。", "answer": "我没有实际操作权限，无法添加歌曲到曲库。"}],
        "candidates": CANDIDATES,
    }),
    ("untargeted_after_old_denial", "那现在呢？", None, {
        "history": [{"question": "帮我加首歌。", "answer": "我没有实际操作权限，无法添加歌曲到曲库。"}],
    }),
    ("capabilities", "你到底能帮我到哪一步？能建独立的歌单吗？", {"name": "capabilities"}, {}),
    ("progress", "我最近都查过多少词、听过多少首了？", {"name": "study_progress"}, {}),
    ("grammar_paraphrase", "Should I say 'She suggested going home' or 'She suggested to go home'? Why?", None, {}),
    ("lyric_paraphrase", "这首歌说 you pulled me through，这是把人拉过去吗？", None, {}),
    ("recommend_paraphrase", "我的水平在 B1，想要一首容易跟唱的慢民谣。", {
        "name": "recommend_songs", "level": "B1", "count": 1, "style": "folk", "slow": True,
    }, {}),
    ("search_paraphrase", "我在找一首叫 Perfect 的，想确认是 Ed Sheeran 的版本。", {
        "name": "find_song", "query_contains": "perfect",
    }, {}),
    ("save_paraphrase", "Add the first and last of the three songs you listed, please.", {
        "name": "add_songs", "selection": [1, 3],
    }, {"history": HISTORY, "candidates": CANDIDATES}),
    ("status_paraphrase", "它们在我电脑上有音频文件了吗？", {"name": "library_status"}, {
        "history": HISTORY, "candidates": CANDIDATES,
    }),
    ("capabilities_paraphrase", "这个工具支持独立的分类歌单吗？现在先别动曲库。", {"name": "capabilities"}, {
        "history": HISTORY, "candidates": CANDIDATES,
    }),
    ("progress_paraphrase", "How many words have I looked up in this app?", {"name": "study_progress"}, {}),
]

ANSWER_CHECKS = {
    "cefr_explanation": [r"CEFR|欧洲语言共同参考", r"中级|独立使用"],
    "grammar_correction": [r"look forward to\s+hearing", r"介词|动名词|preposition|gerund"],
    "grammar_contrast": [r"过去|虚拟|past|unreal", r"现在|不符|非事实|反事实|现实|contrary"],
    "grammar_new_example": [r"\bI wish I\b", r"work|job|office|meet|deadline|project|boss|colleague|code|company|client"],
    "lyric_current": [r"惊艳|惊叹|惊喜|震撼|屏住呼吸|赞叹|美得|窒息"],
    "lyric_explicit": [r"听说", r"安定|安顿|成家|定居|婚|稳定", r"短语|固定|语境|字面|整体|直译"],
    "lyric_metaphor": [r"希望|慰藉|温暖|支撑|安慰|指引|力量", r"比喻|隐喻|不是.*灯|象征"],
    "no_save": [r"CEFR|欧洲语言共同参考", r"中级|独立使用"],
    "no_save_without_target": [r"哪|什么歌|歌名|告诉我|which|title"],
    "untargeted_after_old_denial": [r"哪首歌|歌名|要找的歌"],
    "grammar_paraphrase": [r"suggested going", r"gerund|动名词|-ing|verb-ing"],
    "lyric_paraphrase": [r"帮助|帮.*度过|挺过|渡过|走出|撑过"],
}

GROUNDING = {
    "grammar_correction": {"grammar_reference": "look forward to 的 to 是介词，后接名词或 -ing 形式。"},
    "grammar_contrast": {"grammar_reference": "wish 后用过去式，表示与现在事实不同的愿望。know 的过去式是 knew，过去分词是 known。"},
    "grammar_paraphrase": {"grammar_reference": "suggest 后可接动名词或 that 从句，但不接 to + 动词原形。"},
    "lyric_explicit": {"reference": "heard that：听说。用于转述得到的消息。settled down：安定下来，常指成家或过上安稳的生活。"},
}


def matches_action(result, expected):
    action = result.get("action")
    if expected is None:
        return bool(result.get("reply")) and action is None
    if not action or action["name"] != expected["name"]:
        return False
    arguments = action["arguments"]
    if expected.get("all") is True and set(arguments.get("selection", [])) == set(range(1, len(CANDIDATES) + 1)):
        return True
    return all(
        value.casefold() in arguments.get("query", "").casefold()
        if key == "query_contains" else arguments.get(key) == value
        for key, value in expected.items() if key != "name"
    )


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    grounded = "--grounded" in sys.argv
    print(json.dumps({"model": os.fspath(MODEL_DIR), "grounded": grounded}, ensure_ascii=False), flush=True)
    failed = False
    case_ids = {arg for arg in sys.argv[1:] if not arg.startswith("--")}
    trial_tools = True if "--trial-tools" in sys.argv else None
    for case, query, expected, context in CASES:
        if case_ids and case not in case_ids:
            continue
        started = time.monotonic()
        references = GROUNDING.get(case, {}) if grounded else {}
        result = handle_chat({"query": query, "level": "B1", "tool_protocol": 1, **context, **references}, allow_tools=trial_tools)
        routing_ok = matches_action(result, expected)
        answer_ok = all(re.search(pattern, result.get("reply", ""), re.I)
                        for pattern in ANSWER_CHECKS[case]) if case in ANSWER_CHECKS else None
        print(json.dumps({
            "case": case, "seconds": round(time.monotonic() - started, 2),
            "routing_ok": routing_ok, "answer_checks_ok": answer_ok, "result": result,
        }, ensure_ascii=False), flush=True)
        failed |= not routing_ok or answer_ok is False
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
