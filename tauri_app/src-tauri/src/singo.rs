use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
pub struct ChatTurn {
    pub question: String,
    pub answer: String,
    #[serde(default)]
    pub queries: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "name", content = "arguments", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    RecommendSongs(Recommendation),
    FindSong { query: String },
    FindSongByLyric { query: String },
    AddSongs {
        #[serde(default)]
        selection: Vec<usize>,
        #[serde(default)]
        all: bool,
    },
    DeleteSong { query: Option<String> },
    PlaySong { query: String },
    PlaybackControl {
        action: String,
        speed: Option<f32>,
        loop_mode: Option<String>,
    },
    AdjustLyricTiming {
        query: Option<String>,
        delta_ms: Option<i32>,
        #[serde(default)]
        reset: bool,
    },
    AlignSongMedia {
        query: Option<String>,
        mode: Option<String>,
    },
    RepairMissingAudio {
        query: Option<String>,
        #[serde(default)]
        all_missing: bool,
    },
    LibraryStatus { query: Option<String> },
    StartVocabQuiz {},
    UnsupportedFeature { request_summary: String },
    Capabilities {},
    StudyProgress {},
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recommendation {
    pub level: Option<String>,
    pub style: Option<String>,
    pub count: Option<usize>,
    #[serde(default)]
    pub slow: bool,
    #[serde(default)]
    pub fresh: bool,
}

#[derive(Default)]
pub struct PendingImport {
    next_id: u64,
    plan: Option<(u64, Vec<String>)>,
}

impl PendingImport {
    pub fn stage(&mut self, tracks: Vec<String>) -> u64 {
        self.next_id += 1;
        self.plan = Some((self.next_id, tracks));
        self.next_id
    }

    pub fn take(&mut self, id: u64) -> Option<Vec<String>> {
        if self.plan.as_ref().is_some_and(|(pending_id, _)| *pending_id == id) {
            return self.plan.take().map(|(_, tracks)| tracks);
        }
        None
    }

    pub fn clear(&mut self) {
        self.plan = None;
    }
}

pub const CAPABILITIES: &str = "我可以做两件事——英语伴学讲解，以及作为桥梁帮你调用软件里的固定脚本：\n1. 语文/英语学习：解释单词、词组搭配、语法、歌词精讲、造句批改、发起生词小考与导出 Anki 生词本。\n2. 歌曲与歌词管理脚本：推荐未入库歌曲、播/停/切歌、调语速与循环模式、歌词偏移微调、AI 听音重打时间轴；安装 Plus 加强包后额外支持在线搜歌入库、补齐缺失音频与换源。\n3. 超出能力范围的操作（如自定义独立歌单、AI 消除人声、打分唱歌等）当前暂不支持，我会如实说明，不编造功能。";

pub fn song_vocabulary_question(text: &str) -> bool {
    let lower = text.to_lowercase();
    let about_song = ["这首歌", "当前歌曲", "这首", "歌词"].iter().any(|term| lower.contains(term));
    ["重点词", "词汇分布", "词汇依据", "为什么高亮", "为什么标", "为何高亮", "标出来", "标色"]
        .iter().any(|phrase| lower.contains(phrase))
        || (about_song && (["词汇级别", "难度", "几级", "什么水平", "什么级别", "分级", "等级", "cefr", "评级"]
            .iter().any(|term| lower.contains(term)) || (lower.contains("为什么") && level_in(text).is_some())))
}
pub const PLAYLIST_LIMIT: &str =
    "曲库目前没有独立的自定义歌单。你可以把推荐的歌曲加入曲库。";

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
    SongPick {
        artist: "The Beatles",
        title: "Hello, Goodbye",
        level: "A1",
        style: "pop",
        slow: false,
        focus: "练日常问候和 I say / you say",
    },
    SongPick {
        artist: "Bob Marley & The Wailers",
        title: "Three Little Birds",
        level: "A2",
        style: "chill",
        slow: true,
        focus: "练 don't 祈使句和 gonna 的口语用法",
    },
    SongPick {
        artist: "Ben E. King",
        title: "Stand by Me",
        level: "B1",
        style: "pop",
        slow: true,
        focus: "练 when 引导的句子和 stand by someone",
    },
    SongPick {
        artist: "John Lennon",
        title: "Imagine",
        level: "B1",
        style: "pop",
        slow: true,
        focus: "练祈使句和 there is 的缩写",
    },
    SongPick {
        artist: "Tracy Chapman",
        title: "Fast Car",
        level: "B2",
        style: "folk",
        slow: true,
        focus: "练叙述视角和日常口语缩读",
    },
    SongPick {
        artist: "Bob Dylan",
        title: "Subterranean Homesick Blues",
        level: "C2",
        style: "folk",
        slow: false,
        focus: "挑战快速连读、俚语和文化指涉",
    },
    SongPick {
        artist: "Elvis Presley",
        title: "Can't Help Falling in Love",
        level: "A2",
        style: "chill",
        slow: true,
        focus: "练 shall I 与 can't help doing 固定搭配",
    },
    SongPick {
        artist: "Westlife",
        title: "My Love",
        level: "A2",
        style: "pop",
        slow: true,
        focus: "练日常情感词汇与一般现在/过去时切换",
    },
    SongPick {
        artist: "Jason Mraz",
        title: "I'm Yours",
        level: "B1",
        style: "folk",
        slow: false,
        focus: "练口语连读与 hesitate / reckon 等常用词",
    },
    SongPick {
        artist: "Norah Jones",
        title: "Don't Know Why",
        level: "B1",
        style: "chill",
        slow: true,
        focus: "练虚拟语气与抒情慢速跟唱",
    },
    SongPick {
        artist: "James Blunt",
        title: "You're Beautiful",
        level: "B1",
        style: "pop",
        slow: true,
        focus: "练过去进行时与细节描写",
    },
    SongPick {
        artist: "Keane",
        title: "Somewhere Only We Know",
        level: "B1",
        style: "rock",
        slow: true,
        focus: "练定语从句与怀旧表达",
    },
    SongPick {
        artist: "Bruno Mars",
        title: "Just the Way You Are",
        level: "A2",
        style: "pop",
        slow: false,
        focus: "练形容词修饰与 praise 常用句型",
    },
    SongPick {
        artist: "Ed Sheeran",
        title: "Thinking Out Loud",
        level: "B1",
        style: "pop",
        slow: true,
        focus: "练 will / when 时间状语从句与比喻",
    },
    SongPick {
        artist: "Coldplay",
        title: "Fix You",
        level: "B1",
        style: "rock",
        slow: true,
        focus: "练 when you try your best 等安慰表达",
    },
    SongPick {
        artist: "Oasis",
        title: "Wonderwall",
        level: "B2",
        style: "rock",
        slow: false,
        focus: "练英式发音与 there are many things that…",
    },
    SongPick {
        artist: "Simon & Garfunkel",
        title: "The Sound of Silence",
        level: "B2",
        style: "folk",
        slow: true,
        focus: "练书面意象词与长句意群断句",
    },
    SongPick {
        artist: "Lana Del Rey",
        title: "Young and Beautiful",
        level: "B2",
        style: "chill",
        slow: true,
        focus: "练 will you still love me 等条件设问",
    },
    SongPick {
        artist: "Maroon 5",
        title: "Sunday Morning",
        level: "B2",
        style: "pop",
        slow: true,
        focus: "练轻松节奏下的日常场景词汇",
    },
    SongPick {
        artist: "Eagles",
        title: "Hotel California",
        level: "C1",
        style: "rock",
        slow: false,
        focus: "练叙事长篇、倒装与隐喻词汇",
    },
    SongPick {
        artist: "Sia",
        title: "Chandelier",
        level: "B2",
        style: "pop",
        slow: false,
        focus: "练情绪张力表达与连读弱读",
    },
];

pub fn level_in(text: &str) -> Option<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|word| {
            ["a1", "a2", "b1", "b2", "c1", "c2"]
                .iter()
                .any(|level| word.eq_ignore_ascii_case(level))
        })
}

fn level_help(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    if !["意思", "是什么", "什么水平", "按什么", "指什么", "标准", "怎么判断", "what does", "what is"].iter()
        .any(|word| lower.contains(word)) {
        return None;
    }
    match level_in(text)?.to_ascii_uppercase().as_str() {
        "A1" => Some("A1 是 CEFR 的入门水平。你能理解熟悉的日常表达，也能用简单句介绍自己。"),
        "A2" => Some("A2 是 CEFR 的基础水平。你能理解常见的日常表达，也能完成简单的信息交流。"),
        "B1" => Some("B1 是 CEFR 的中级英语水平。你能听懂熟悉话题的要点，也能讲述经历和简单说明理由。\n「B1 歌曲」是学习建议。选歌时，看歌词词汇、句型和语速是否适合这个水平。"),
        "B2" => Some("B2 是 CEFR 的中高级水平。你能理解较复杂的内容，也能表达观点并说明理由。"),
        "C1" => Some("C1 是 CEFR 的高级水平。你能理解较长且有难度的内容，也能理解隐含意思。"),
        "C2" => Some("C2 是 CEFR 的最高等级。你能轻松理解大部分听到或读到的内容，并准确表达细微差别。"),
        _ => None,
    }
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

pub fn grammar_reference(question: &str, history: &[ChatTurn]) -> Option<&'static str> {
    let references = [
        ("look forward to", "look forward to 的 to 是介词，后接名词或 -ing 形式。例句是 I look forward to meeting the team."),
        ("wish i", "wish 后用过去式，表示与现在事实不同的愿望。know 的过去式是 knew，过去分词是 known。用 had + 过去分词，表示对过去的遗憾。例句是 I wish I knew the answer 和 I wish I had started earlier."),
        ("wish she", "wish 后用过去式，表示与现在事实不同的愿望。例句是 She wishes she lived closer to work."),
        ("stop to", "stop doing 表示停止当前的动作。stop to do 表示停下原来的事，然后去做另一件事。"),
        ("remember to", "remember to do 表示记得要做的事。remember doing 表示记得做过的事。"),
        ("suggested", "suggest 后可接名词、动名词或 that 从句。例句是 She suggested going home 和 She suggested that we go home。用这个结构时，suggest 后不接 to + 动词原形。"),
        ("avoid", "avoid 后可接名词或动名词。例句是 We avoided driving at night。"),
        ("decided to", "decide 后可接 to + 动词原形。例句是 They decided to wait。"),
        ("must have", "must have + 过去分词常表示对过去的强推测。例句是 She must have missed the train."),
        ("should have", "should have + 过去分词常表示过去该做却未做的事，也可以表示对过去情况的预期。"),
        ("prefer", "prefer 后可接名词、-ing 形式或 to + 动词原形。比较时可用 prefer A to B 或 prefer to do A rather than do B。"),
    ];
    let current = question.to_lowercase();
    if let Some((_, note)) = references.iter().find(|(term, _)| current.contains(term)) {
        return Some(note);
    }
    if is_followup(question) || ["同一个", "同样的", "same structure"].iter().any(|term| current.contains(term)) {
        let previous = history.last()?.question.to_lowercase();
        return references.iter().find_map(|(term, note)| previous.contains(term).then_some(*note));
    }
    None
}

pub fn explicit_song_search(text: &str) -> Option<&str> {
    text.strip_prefix("搜 ")
        .or_else(|| text.strip_prefix("搜歌 "))
        .or_else(|| text.strip_prefix("搜歌："))
        .or_else(|| text.strip_prefix("搜歌:"))
        .or_else(|| text.get(..7).filter(|prefix| prefix.eq_ignore_ascii_case("search "))
            .and_then(|_| text.get(7..)))
        .map(str::trim)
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
