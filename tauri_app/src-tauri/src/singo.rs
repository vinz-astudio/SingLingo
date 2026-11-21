use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
pub struct ChatTurn {
    pub question: String,
    pub answer: String,
}

pub const CAPABILITIES: &str = "我可以查词、讲当前歌词、回答英语问题，也能根据学习目标推荐歌曲。\n输入「搜 歌名」可搜歌入库。输入「学习进度」可查看查词和播放记录。\n曲库保存歌曲，目前没有独立歌单或批量加歌。";
pub const PLAYLIST_LIMIT: &str =
    "目前没有独立歌单或批量加歌。你可以点击推荐下方的搜索按钮，一首一首加入曲库。";

pub fn help_reply(question: &str) -> Option<&'static str> {
    if [
        "你能做什么",
        "你会做什么",
        "你可以做什么",
        "能帮我做什么",
        "你有什么功能",
        "工具能做什么",
        "怎么玩",
        "功能说明",
    ]
    .iter()
    .any(|phrase| question.contains(phrase))
    {
        return Some(CAPABILITIES);
    }
    if [
        "加入歌单",
        "加进歌单",
        "添加到歌单",
        "添加进歌单",
        "批量加歌",
    ]
    .iter()
    .any(|phrase| question.contains(phrase))
    {
        return Some(PLAYLIST_LIMIT);
    }
    None
}

pub fn study_note(question: &str, history: &[ChatTurn]) -> Option<&'static str> {
    if (question.contains("例子") || question.contains("例句"))
        && history
            .last()
            .is_some_and(|turn| second_conditional(&turn.question.to_lowercase()))
        && ["这个结构", "再", "新"]
            .iter()
            .any(|term| question.contains(term))
    {
        return Some("If I knew her number, I would call her. 如果我知道她的号码，我就会打电话给她。\nif 后用 knew，主句用 would call。");
    }
    level_help(question)
        .or_else(|| {
            if is_followup(question) {
                return history.last().and_then(|last| level_help(&last.question));
            }
            None
        })
        .or_else(|| english_note(&question.to_lowercase()))
}

pub struct SongPick {
    pub artist: &'static str,
    pub title: &'static str,
    pub level: &'static str,
    pub style: &'static str,
    pub slow: bool,
    pub focus: &'static str,
}

pub const PICKS: &[SongPick] = &[
    SongPick {
        artist: "Bruno Mars",
        title: "Count on Me",
        level: "A2",
        style: "pop",
        slow: false,
        focus: "练 if 条件句和 can 表示能力",
    },
    SongPick {
        artist: "Adele",
        title: "Someone Like You",
        level: "B1",
        style: "pop",
        slow: true,
        focus: "练 I heard that… 和 settle down",
    },
    SongPick {
        artist: "Ed Sheeran",
        title: "Perfect",
        level: "B1",
        style: "pop",
        slow: true,
        focus: "练叙述过去与描述感受",
    },
    SongPick {
        artist: "Passenger",
        title: "Let Her Go",
        level: "B1",
        style: "folk",
        slow: true,
        focus: "练 only… when… 和动词原形",
    },
    SongPick {
        artist: "Coldplay",
        title: "Yellow",
        level: "B1",
        style: "rock",
        slow: false,
        focus: "练 look at 和 shine for",
    },
    SongPick {
        artist: "Billie Eilish",
        title: "Ocean Eyes",
        level: "B2",
        style: "chill",
        slow: true,
        focus: "练比喻和现在完成进行时",
    },
    SongPick {
        artist: "OneRepublic",
        title: "Counting Stars",
        level: "B2",
        style: "pop",
        slow: false,
        focus: "练 I've been… 和动词 -ing 形式",
    },
    SongPick {
        artist: "Vance Joy",
        title: "Riptide",
        level: "B2",
        style: "folk",
        slow: false,
        focus: "练 afraid of 和口语缩读",
    },
    SongPick {
        artist: "Coldplay",
        title: "Viva La Vida",
        level: "C1",
        style: "rock",
        slow: false,
        focus: "练 used to 和叙事隐喻",
    },
    SongPick {
        artist: "Hozier",
        title: "Take Me to Church",
        level: "C1",
        style: "pop",
        slow: false,
        focus: "练宗教意象和比喻",
    },
];

pub fn level_in(text: &str) -> Option<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|word| {
            ["a2", "b1", "b2", "c1"]
                .iter()
                .any(|level| word.eq_ignore_ascii_case(level))
        })
}

fn level_help(text: &str) -> Option<&'static str> {
    (level_in(text).is_some_and(|level| level.eq_ignore_ascii_case("b1"))
        && ["意思", "什么", "指什么", "标准", "解释", "怎么判断"].iter().any(|word| text.contains(word)))
        .then_some("B1 是 CEFR 的中级英语水平。「B1 歌曲」指适合该水平练习的歌曲。\n选歌时看两点。第一，多数词和句型你能听懂。第二，语速和发音让你能跟读。歌曲难度是学习建议。")
}

fn second_conditional(text: &str) -> bool {
    ["第二条件句", "第二类条件句", "second conditional"]
        .iter()
        .any(|term| text.contains(term))
}

fn english_note(text: &str) -> Option<&'static str> {
    if second_conditional(text) {
        return Some("第二条件句用来想象现在或将来不太可能发生的事。\n结构是 if + 一般过去时，主句用 would + 动词原形。\n例：If I had more time, I would sing every day. 如果我有更多时间，我就会每天唱歌。");
    }
    if (text.contains("现在完成时") && (text.contains("一般过去时") || text.contains("过去式")))
        || (text.contains("have lived") && text.matches("lived").count() >= 2)
    {
        return Some("现在完成时把过去的事和现在联系起来。一般过去时把事情放在过去。\nI have lived here for five years. 通常表示我在这里住了五年，现在还住这里。\nI lived here for five years. 表示过去有一段五年的居住期，通常表示现在已不住这里。");
    }
    if (text.contains("she goes")
        && (text.contains("为什么") || text.contains("why") || text.contains("instead of go")))
        || text.contains("第三人称单数")
        || text.contains("third-person singular")
    {
        return Some("一般现在时中，第三人称单数主语通常接动词的 -s 或 -es 形式。\nI go to school. / She goes to school.\n有助动词 does 时，主要动词用原形。例：Does she go to school?");
    }
    if text.contains("used to") && text.contains("be used to") {
        return Some("used to + 动词原形表示过去的习惯或状态。例：I used to sing every day.\nbe used to + 名词或 -ing 形式表示习惯于某事。例：I'm used to singing in public.");
    }
    if text.contains("since")
        && text.contains("for")
        && (text.contains("区别") || text.contains("difference"))
    {
        return Some("since 接起点。例：since Monday。for 接时长。例：for three days。\nI have been here since Monday. / I have been here for three days.");
    }
    None
}

pub fn search_request(text: &str) -> Option<&str> {
    let prefixes = [
        "帮我找一下",
        "帮我搜一下",
        "帮我搜索",
        "帮我找",
        "帮我搜",
        "搜索",
        "查找",
    ];
    prefixes
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .map(|query| query.trim_start_matches([' ', '：', ':']).trim())
        .filter(|query| {
            !["语法", "错误", "问题", "错别字"]
                .iter()
                .any(|term| query.contains(term))
        })
}

pub fn is_followup(text: &str) -> bool {
    let text = text.trim_matches(|c: char| c.is_whitespace() || "…。，！？?!".contains(c));
    [
        "所以是什么意思",
        "是什么意思",
        "什么意思",
        "为什么",
        "再说清楚一点",
    ]
    .iter()
    .any(|suffix| text.ends_with(suffix) && text.chars().count() <= 14)
}

pub fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '\'')
        .filter(|part| !part.is_empty())
        .collect()
}

pub fn dictionary_term(question: &str) -> Option<&str> {
    if let Some(term) = question.strip_prefix("查词 ") {
        return Some(term.trim());
    }
    if !question.contains("意思") && !question.contains("怎么读") {
        return None;
    }
    let tokens = words(question);
    (tokens.len() == 1).then(|| tokens[0])
}

pub fn track_text(artist: &str, title: &str) -> String {
    format!("{artist} - {title}")
}
