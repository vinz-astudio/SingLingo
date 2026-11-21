use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Token {
    pub text: String,
    #[serde(default)]
    pub lemma: String,
    #[serde(default)]
    pub cefr: String,
    #[serde(default)]
    pub phonetic: String,
    #[serde(default)]
    pub definition: String,
    #[serde(rename = "type", default)]
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time: f64,
    #[serde(default)]
    pub raw_text: String,
    #[serde(default)]
    pub tokens: Vec<Token>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SongMetrics {
    #[serde(default)]
    pub difficulty_tier: String,
    #[serde(default)]
    pub ttr: f64,
    #[serde(default)]
    pub total_content_words: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SongAnalysis {
    #[serde(default)]
    pub metrics: SongMetrics,
    #[serde(default)]
    pub lines: Vec<LyricLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub audio_url: Option<String>,
    #[serde(default)]
    pub grammar_focus: String,
    #[serde(default)]
    pub grammar_note: String,
    #[serde(default)]
    pub ielts_band: String,
    #[serde(default)]
    pub analysis: SongAnalysis,
}

impl Song {
    pub fn level_badge(&self) -> String {
        let tier = self.analysis.metrics.difficulty_tier.as_str();
        let (ielts, cefr) = match tier {
            "C1 冲刺" => ("雅思 7.5–8.5", "C1"),
            "B2-C1 进阶" => ("雅思 6.5–7.5", "B2–C1"),
            "B1-B2 巩固" => ("雅思 5.5–6.5", "B1–B2"),
            "A2-B1 基础" => ("雅思 4.5–5.5", "A2–B1"),
            _ => {
                if self.ielts_band.contains("7.5") {
                    ("雅思 7.5–8.5", "C1")
                } else if self.ielts_band.contains("6.5") {
                    ("雅思 6.5–7.5", "B2–C1")
                } else if self.ielts_band.contains("5.5") {
                    ("雅思 5.5–6.5", "B1–B2")
                } else {
                    ("雅思 4.5–5.5", "A2–B1")
                }
            }
        };
        format!("{} · {}", ielts, cefr)
    }

    pub fn mp3_path(&self, media_dir: &Path) -> Option<PathBuf> {
        let url = self.audio_url.as_ref()?;
        let fname = Path::new(url).file_name()?;
        let p = media_dir.join(fname);
        if p.exists() { Some(p) } else { None }
    }
}

pub fn load_songs(media_dir: &Path) -> Vec<Song> {
    let lib_path = media_dir.join("library.json");
    let Ok(raw) = fs::read_to_string(&lib_path) else {
        return Vec::new();
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, Song>>(&raw) else {
        return Vec::new();
    };
    let mut songs: Vec<Song> = map.into_values().collect();
    songs.sort_by(|a, b| a.title.cmp(&b.title));
    songs
}

// --- Dictionary ---
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DictEntry {
    #[serde(default)]
    pub word: String,
    #[serde(default)]
    pub cefr: String,
    #[serde(default)]
    pub phonetic: String,
    #[serde(default)]
    pub zh_explain: String,
    #[serde(default)]
    pub definition: String,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Deserialize)]
struct OxfordRaw {
    #[serde(default)]
    word: String,
    #[serde(default)]
    cefr: String,
    #[serde(default)]
    phon_n_am: String,
    #[serde(default)]
    phon_br: String,
    #[serde(default)]
    definition: String,
}

pub struct DictionaryStore {
    pub oxford: HashMap<String, DictEntry>,
    pub cache: HashMap<String, DictEntry>,
    cache_path: PathBuf,
}

impl DictionaryStore {
    pub fn load(data_dir: &Path) -> Self {
        let mut oxford = HashMap::new();
        let ox_path = data_dir.join("oxford_5000.json");
        if let Ok(raw) = fs::read_to_string(&ox_path) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, OxfordRaw>>(&raw) {
                for item in map.into_values() {
                    let w = item.word.trim().to_lowercase();
                    if !w.is_empty() && !oxford.contains_key(&w) {
                        let phon = if !item.phon_n_am.is_empty() {
                            item.phon_n_am
                        } else {
                            item.phon_br
                        };
                        oxford.insert(
                            w.clone(),
                            DictEntry {
                                word: w,
                                cefr: item.cefr.trim().to_uppercase(),
                                phonetic: phon,
                                zh_explain: String::new(),
                                definition: item.definition,
                                source: "Oxford5000".into(),
                            },
                        );
                    }
                }
            }
        }

        let cache_path = data_dir.join("dict_cache.json");
        let cache = fs::read_to_string(&cache_path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, DictEntry>>(&s).ok())
            .unwrap_or_default();

        Self {
            oxford,
            cache,
            cache_path,
        }
    }

    pub fn get_local(&self, word: &str, lemma: &str) -> Option<DictEntry> {
        let w = word.trim().to_lowercase();
        let l = if lemma.is_empty() { w.clone() } else { lemma.trim().to_lowercase() };

        if let Some(c) = self.cache.get(&l).or_else(|| self.cache.get(&w)) {
            if !c.zh_explain.is_empty() || !c.definition.is_empty() {
                return Some(c.clone());
            }
        }
        None
    }

    pub fn insert_and_save(&mut self, key: String, entry: DictEntry) {
        self.cache.insert(key, entry);
        if let Ok(json) = serde_json::to_string_pretty(&self.cache) {
            let _ = fs::write(&self.cache_path, json);
        }
    }

    pub fn spawn_lookup(&self, word: String, lemma: String, tx: Sender<(String, DictEntry)>) {
        let w_low = word.trim().to_lowercase();
        let l_low = if lemma.is_empty() { w_low.clone() } else { lemma.trim().to_lowercase() };
        let ox_base = self.oxford.get(&l_low).or_else(|| self.oxford.get(&w_low)).cloned();

        std::thread::spawn(move || {
            let mut entry = ox_base.unwrap_or_else(|| DictEntry {
                word: w_low.clone(),
                ..Default::default()
            });

            // 1. Fetch concise Chinese meaning from Youdao suggest API
            let zh = fetch_youdao_zh(&w_low).or_else(|| {
                if l_low != w_low { fetch_youdao_zh(&l_low) } else { None }
            });
            if let Some(z) = zh {
                entry.zh_explain = z;
            }

            // 2. If missing English definition, fetch FreeDictionaryAPI
            if entry.definition.is_empty() {
                if let Some((phon, def)) = fetch_freedict(&l_low).or_else(|| {
                    if l_low != w_low { fetch_freedict(&w_low) } else { None }
                }) {
                    if entry.phonetic.is_empty() {
                        entry.phonetic = phon;
                    }
                    entry.definition = def;
                    if entry.source.is_empty() {
                        entry.source = "FreeDictionaryAPI".into();
                    }
                }
            }

            let key = if !entry.word.is_empty() { entry.word.clone() } else { l_low };
            let _ = tx.send((key, entry));
        });
    }
}

fn fetch_youdao_zh(term: &str) -> Option<String> {
    let url = format!("https://dict.youdao.com/suggest?q={}&num=1&doctype=json", term);
    let resp = ureq::get(&url)
        .set("User-Agent", "Mozilla/5.0")
        .timeout(std::time::Duration::from_secs(4))
        .call()
        .ok()?;
    let val: serde_json::Value = resp.into_json().ok()?;
    val.get("data")?
        .get("entries")?
        .get(0)?
        .get("explain")?
        .as_str()
        .map(|s| s.to_string())
}

fn fetch_freedict(term: &str) -> Option<(String, String)> {
    let url = format!("https://api.dictionaryapi.dev/api/v2/entries/en/{}", term);
    let resp = ureq::get(&url)
        .set("User-Agent", "Mozilla/5.0")
        .timeout(std::time::Duration::from_secs(5))
        .call()
        .ok()?;
    let arr: serde_json::Value = resp.into_json().ok()?;
    let first = arr.get(0)?;
    let mut phon = first
        .get("phonetic")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if phon.is_empty() {
        if let Some(phons) = first.get("phonetics").and_then(|v| v.as_array()) {
            for p in phons {
                if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                    if !t.is_empty() {
                        phon = t.to_string();
                        break;
                    }
                }
            }
        }
    }
    let mut defs = Vec::new();
    if let Some(meanings) = first.get("meanings").and_then(|v| v.as_array()) {
        for m in meanings.iter().take(2) {
            let pos = m.get("partOfSpeech").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(d) = m
                .get("definitions")
                .and_then(|v| v.get(0))
                .and_then(|v| v.get("definition"))
                .and_then(|v| v.as_str())
            {
                if pos.is_empty() {
                    defs.push(d.to_string());
                } else {
                    defs.push(format!("({}) {}", pos, d));
                }
            }
        }
    }
    if defs.is_empty() {
        None
    } else {
        Some((phon, defs.join(" | ")))
    }
}

// --- Study Log ---
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WordStat {
    pub word: String,
    pub lemma: String,
    pub count: u32,
    pub last_seen: u64,
    #[serde(default)]
    pub zh: String,
    #[serde(default)]
    pub phonetic: String,
    #[serde(default)]
    pub song: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SongStat {
    pub plays: u32,
    pub last_played: u64,
    pub loops: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StudyLog {
    #[serde(default)]
    pub words: HashMap<String, WordStat>,
    #[serde(default)]
    pub songs: HashMap<String, SongStat>,
}

fn now_ts() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl StudyLog {
    pub fn load(media_dir: &Path) -> Self {
        let p = media_dir.join("study_log.json");
        fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<StudyLog>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, media_dir: &Path) {
        let p = media_dir.join("study_log.json");
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(p, json);
        }
    }

    pub fn record_hover(&mut self, media_dir: &Path, word: &str, lemma: &str, zh: &str, phon: &str, song: &str) {
        let key = if lemma.is_empty() { word } else { lemma }.trim().to_lowercase();
        if key.len() <= 1 {
            return;
        }
        let e = self.words.entry(key.clone()).or_insert_with(|| WordStat {
            word: word.to_string(),
            lemma: key,
            ..Default::default()
        });
        e.count += 1;
        e.last_seen = now_ts();
        if !zh.is_empty() { e.zh = zh.to_string(); }
        if !phon.is_empty() { e.phonetic = phon.to_string(); }
        if !song.is_empty() { e.song = song.to_string(); }
        self.save(media_dir);
    }

    pub fn record_play(&mut self, media_dir: &Path, song_id: &str) {
        let e = self.songs.entry(song_id.to_string()).or_default();
        e.plays += 1;
        e.last_played = now_ts();
        self.save(media_dir);
    }

    pub fn top_words(&self, limit: usize) -> Vec<WordStat> {
        let mut list: Vec<WordStat> = self.words.values().cloned().collect();
        list.sort_by(|a, b| b.count.cmp(&a.count).then(b.last_seen.cmp(&a.last_seen)));
        list.truncate(limit);
        list
    }
}

// --- Fast Zero-Hallucination Helper + Bot Intent Router ---
pub fn explain_line_fast(line: &LyricLine, grammar_focus: &str) -> String {
    let text = line.raw_text.as_str();
    let low = text.to_lowercase();
    let mut notes = Vec::new();
    notes.extend(phrase_notes(text));

    let contractions = [
        ("i'd", "I'd = I would (习惯/虚拟) 或 I had"),
        ("you'd", "you'd = you had 或 you would"),
        ("'ll", "'ll = will (一般将来缩读)"),
        ("'ve", "'ve = have (现在完成时)"),
        ("gonna", "gonna = going to (口语连读)"),
        ("wanna", "wanna = want to (口语连读)"),
        ("ain't", "ain't = am/is/are not (非正式)"),
        ("'cause", "'cause = because (口语省音)"),
    ];
    let mut c_hits = Vec::new();
    for (pat, desc) in contractions {
        if low.contains(pat) {
            c_hits.push(desc);
        }
    }
    if !c_hits.is_empty() {
        notes.push(format!("🗣 口语缩略: {}", c_hits.into_iter().take(2).collect::<Vec<_>>().join("；")));
    }

    let mut seen = HashSet::new();
    let mut hi = Vec::new();
    for t in &line.tokens {
        if (t.cefr == "C1" || t.cefr == "B2") && seen.insert(t.text.to_lowercase()) {
            hi.push(format!("{}({})", t.text, t.cefr));
        }
    }
    if !hi.is_empty() {
        notes.push(format!("📘 进阶词: {}", hi.join("、")));
    }

    if !grammar_focus.is_empty() {
        notes.push(format!("🎯 本曲语法: {}", grammar_focus));
    }

    if notes.is_empty() {
        notes.push("本地资料没有匹配本句的表达。".into());
    }
    notes.join("\n")
}

pub fn recommend_song<'a>(songs: &'a [Song], log: &StudyLog, keyword: &str) -> Option<(&'a Song, String)> {
    let kw = keyword.to_lowercase();
    let mut best: Option<(i32, &'a Song, String)> = None;

    for s in songs {
        let mut score = 0i32;
        let mut reasons = Vec::new();
        let tier = s.analysis.metrics.difficulty_tier.as_str();
        let plays = log.songs.get(&s.id).map(|x| x.plays).unwrap_or(0);

        if !kw.is_empty() {
            let hay = format!("{} {} {} {}", s.title, s.artist, s.grammar_focus, s.level_badge()).to_lowercase();
            if hay.contains(&kw) {
                score += 60;
                reasons.push("匹配你的点播关键词".to_string());
            }
        }

        if tier.contains("B2-C1") {
            score += 30;
            reasons.push("最契合 B1–B2 进阶区".to_string());
        } else if tier.contains("C1") {
            score += 24;
            reasons.push("C1 高阶冲刺".to_string());
        } else {
            score += 14;
            reasons.push("基础巩固".to_string());
        }

        if !s.grammar_focus.is_empty() {
            score += 10;
            let short_gf = s.grammar_focus.split('(').next().unwrap_or("").trim();
            reasons.push(format!("练{}", short_gf));
        }

        if plays == 0 {
            score += 20;
            reasons.push("尚未听过".to_string());
        } else {
            score -= (plays as i32 * 3).min(15);
        }

        if best.as_ref().map(|b| score > b.0).unwrap_or(true) {
            best = Some((score, s, reasons.join(" · ")));
        }
    }

    best.map(|(_, s, r)| (s, r))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_ai_mode")]
    pub ai_mode: String,
    #[serde(default = "default_true")]
    pub quiz_enabled: bool,
    #[serde(default = "default_volume")]
    pub volume: u32,
    #[serde(default)]
    pub study_level: String,
    #[serde(default)]
    pub study_style: String,
}

fn default_ai_mode() -> String {
    "off".to_string()
}
fn default_true() -> bool {
    true
}
fn default_volume() -> u32 {
    45
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            ai_mode: default_ai_mode(),
            quiz_enabled: true,
            volume: default_volume(),
            study_level: String::new(),
            study_style: String::new(),
        }
    }
}

impl AppSettings {
    pub fn load(media_dir: &Path) -> Self {
        let p = media_dir.join("settings.json");
        let mut settings = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
            .unwrap_or_default();
        if !matches!(settings.ai_mode.as_str(), "off" | "advanced" | "api") {
            settings.ai_mode = default_ai_mode();
        }
        settings
    }

    pub fn save(&self, media_dir: &Path) {
        if fs::create_dir_all(media_dir).is_err() {
            return;
        }
        let p = media_dir.join("settings.json");
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(p, json);
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct QuizQuestion {
    pub word: String,
    pub phonetic: String,
    pub song: String,
    pub options: Vec<String>,
    pub correct_idx: usize,
}

pub fn generate_quiz(log: &StudyLog, dict: &DictionaryStore) -> Option<QuizQuestion> {
    let mut candidates: Vec<&WordStat> = log
        .words
        .values()
        .filter(|w| !w.zh.trim().is_empty() && w.zh != "暂无释义" && !w.zh.contains("拟声词"))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| b.count.cmp(&a.count).then(b.last_seen.cmp(&a.last_seen)));
    let seed = (now_ts() as usize) % candidates.len().min(8);
    let target = candidates[seed];

    let mut distractors: Vec<String> = Vec::new();
    for w in &candidates {
        if w.word.to_lowercase() != target.word.to_lowercase() && !w.zh.is_empty() && !distractors.contains(&w.zh) {
            distractors.push(w.zh.clone());
            if distractors.len() >= 3 {
                break;
            }
        }
    }
    if distractors.len() < 3 {
        for e in dict.cache.values() {
            if !e.zh_explain.is_empty() && e.zh_explain != target.zh && !distractors.contains(&e.zh_explain) {
                distractors.push(e.zh_explain.clone());
                if distractors.len() >= 3 {
                    break;
                }
            }
        }
    }
    let fallbacks = ["保持；坚持", "短暂的；瞬间的", "探索；发现", "温和地；轻轻地"];
    for fb in fallbacks {
        if distractors.len() >= 3 {
            break;
        }
        if fb != target.zh && !distractors.contains(&fb.to_string()) {
            distractors.push(fb.to_string());
        }
    }

    let correct_idx = (now_ts() as usize) % 4;
    let mut options = Vec::with_capacity(4);
    let mut d_i = 0;
    for i in 0..4 {
        if i == correct_idx {
            options.push(target.zh.clone());
        } else {
            options.push(distractors.get(d_i).cloned().unwrap_or_else(|| "其他含义".into()));
            d_i += 1;
        }
    }

    Some(QuizQuestion {
        word: target.word.clone(),
        phonetic: target.phonetic.clone(),
        song: target.song.clone(),
        options,
        correct_idx,
    })
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ContextLookupResult {
    pub word: String,
    pub phonetic: String,
    pub zh_explain: String,
    pub definition: String,
    pub phrase_match: String,
    pub matched_indices: Vec<usize>,
    pub context_note: String,
}

const PHRASE_COMBOS: &[(&[&str], &str)] = &[
    (&["pick", "up", "the", "pieces"], "字面是捡起碎片。谈挫折时可指收拾残局、重新振作"),
    (&["picking", "up", "the", "pieces"], "字面是捡起碎片。谈挫折时可指收拾残局、重新振作"),
    (&["picked", "up", "the", "pieces"], "字面是捡起碎片。谈挫折时可指收拾残局、重新振作"),
    (&["picks", "up", "the", "pieces"], "字面是捡起碎片。谈挫折时可指收拾残局、重新振作"),
    (&["settle", "down"], "安定下来、过稳定的生活，也可指静下来"),
    (&["settled", "down"], "安定下来、过稳定的生活，也可指静下来"),
    (&["settling", "down"], "安定下来、过稳定的生活，也可指静下来"),
    (&["settles", "down"], "安定下来、过稳定的生活，也可指静下来"),
    (&["look", "forward", "to"], "期待；盼望（固定三词搭配）"),
    (&["take", "for", "granted"], "视为理所当然（固定搭配）"),
    (&["in", "front", "of"], "在……前面（介词短语）"),
    (&["fall", "in", "love"], "坠入爱河（固定搭配）"),
    (&["on", "my", "own"], "独自地；靠自己"),
    (&["on", "your", "own"], "独自地；靠你自己"),
    (&["in", "the", "end"], "最终；到头来"),
    (&["out", "of", "reach"], "够不到；遥不可及"),
    (&["give", "up"], "放弃；停止"),
    (&["give", "in"], "屈服；让步"),
    (&["hold", "on"], "坚持住；等一下"),
    (&["hold", "back"], "抑制；退缩；隐瞒"),
    (&["break", "down"], "崩溃；出故障；分解"),
    (&["break", "up"], "分手；散开"),
    (&["look", "after"], "照顾；照料"),
    (&["look", "up"], "查阅；抬头看；好转"),
    (&["take", "care"], "保重；小心"),
    (&["take", "off"], "脱下；起飞；突然成功"),
    (&["take", "over"], "接管；取代"),
    (&["get", "over"], "克服；从……恢复"),
    (&["get", "along"], "相处融洽；进展"),
    (&["make", "up"], "编造；和解；弥补；构成"),
    (&["turn", "out"], "结果是；原来是"),
    (&["find", "out"], "发现；查明"),
    (&["figure", "out"], "想明白；弄清楚"),
    (&["come", "true"], "实现；成真"),
    (&["fade", "away"], "逐渐消失；褪去"),
    (&["let", "go"], "放手；释放"),
    (&["let", "down"], "使失望"),
    (&["carry", "on"], "继续下去"),
    (&["keep", "on"], "持续；不断做"),
    (&["run", "out"], "用完；耗尽"),
    (&["run", "away"], "逃离；躲开"),
    (&["walk", "away"], "转身离开"),
    (&["slip", "away"], "悄然流逝；溜走"),
    (&["stand", "by"], "支持；在旁守候"),
    (&["pass", "by"], "经过；流逝"),
    (&["wake", "up"], "醒来；觉醒"),
    (&["grow", "up"], "长大；成熟"),
    (&["calm", "down"], "冷静下来"),
    (&["slow", "down"], "放慢脚步"),
    (&["pick", "up"], "捡起；接；学会"),
    (&["put", "on"], "穿上；上演"),
    (&["hang", "on"], "抓紧；别挂断"),
    (&["wait", "for"], "等待"),
    (&["belong", "to"], "属于"),
    (&["used", "to"], "过去常常（现在已不）"),
    (&["going", "to"], "打算；即将"),
    (&["want", "to"], "想要"),
    (&["have", "to"], "不得不；必须"),
    (&["at", "all"], "根本；完全（常用于否定/疑问）"),
    (&["in", "fact"], "事实上；其实"),
    (&["even", "though"], "即使；尽管"),
    (&["as", "if"], "好像；仿佛"),
    (&["no", "longer"], "不再"),
    (&["no", "more"], "不再；没有更多"),
    (&["by", "myself"], "独自一人"),
    (&["right", "now"], "就在此刻；马上"),
    (&["ever", "since"], "从那时起一直"),
    (&["all", "along"], "一直；自始至终"),
    (&["so", "far"], "到目前为止"),
    (&["kind", "of"], "有点儿；有几分"),
    (&["sort", "of"], "有点儿；算是"),
    (&["because", "of"], "因为；由于"),
    (&["instead", "of"], "代替；而不是"),
    (&["heard", "that"], "听说……；用于转述得到的消息，未说明消息来自谁"),
    (&["breath", "away"], "在 take someone's breath away 中，整个短语表示让某人惊叹"),
];

pub fn phrase_notes(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let tokens: Vec<_> = text.split(|c: char| !c.is_ascii_alphabetic() && c != '\'' && c != '’')
        .filter(|word| !word.is_empty()).collect();
    PHRASE_COMBOS.iter().filter(|(pattern, _)| tokens.windows(pattern.len()).any(|part| part == *pattern))
        .take(3).map(|(pattern, meaning)| format!("词组 {}：{}", pattern.join(" "), meaning)).collect()
}

pub fn analyze_hover_context(
    word: &str,
    lemma: &str,
    entry: &DictEntry,
    line_text: &str,
    line_tokens: &[String],
    token_idx: usize,
    tok_kind: &str,
    grammar_focus: &str,
) -> ContextLookupResult {
    let mut res = ContextLookupResult {
        word: word.to_string(),
        phonetic: entry.phonetic.clone(),
        zh_explain: entry.zh_explain.clone(),
        definition: entry.definition.clone(),
        ..Default::default()
    };

    let low = word.trim().to_lowercase();
    let lem = if lemma.is_empty() { low.as_str() } else { lemma };

    // 1. Check onomatopoeia / vocalizations
    let norm = low.trim_end_matches(|c: char| !c.is_alphabetic());
    let vocal_set = [
        "oh", "ooh", "oooh", "ah", "ahh", "eh", "uh", "um", "mm", "mmm", "hmm",
        "yeah", "yea", "yah", "ya", "na", "la", "da", "whoa", "woah", "hey", "ayy", "shh", "woo",
    ];
    if tok_kind == "onomatopoeia" || vocal_set.contains(&norm) {
        res.zh_explain = "拟声词 / 感叹哼唱词".into();
        res.context_note = "💡 句中作用：用于烘托旋律节奏或情绪起伏，无固定实义，跟唱时注意语气连贯即可。".into();
        return res;
    }

    // 2. Build non-punct token index map for multi-word phrase matching around token_idx
    let word_positions: Vec<(usize, String)> = line_tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| t.chars().any(|c| c.is_alphabetic()))
        .map(|(i, t)| (i, t.to_lowercase()))
        .collect();

    if let Some(pos_in_words) = word_positions.iter().position(|(orig_i, _)| *orig_i == token_idx) {
        let mut best_match: Option<(usize, String, Vec<usize>)> = None;
        for (pat, meaning) in PHRASE_COMBOS {
            let plen = pat.len();
            if plen > word_positions.len() {
                continue;
            }
            let min_start = pos_in_words.saturating_sub(plen - 1);
            let max_start = pos_in_words.min(word_positions.len() - plen);
            for start in min_start..=max_start {
                let slice = &word_positions[start..start + plen];
                let mut ok = true;
                for (k, (_, tok_low)) in slice.iter().enumerate() {
                    let target = pat[k];
                    let is_hovered = start + k == pos_in_words;
                    if tok_low != target && !(is_hovered && lem == target) {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    let phrase_str = slice.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(" ");
                    let orig_indices = slice.iter().map(|(oi, _)| *oi).collect::<Vec<_>>();
                    if best_match.as_ref().map(|b| plen > b.0).unwrap_or(true) {
                        best_match = Some((plen, format!("「{}」= {}", phrase_str, meaning), orig_indices));
                    }
                }
            }
        }
        if let Some((_, pm, idxs)) = best_match {
            res.phrase_match = pm.clone();
            res.matched_indices = idxs;
            res.context_note = format!("💡 组合语境：需结合前后词一起看——{}。", pm);
            return res;
        }
    }

    // 3. Sentence-level contextual clue (neighbors + grammar focus)
    let prev_w = token_idx
        .checked_sub(1)
        .and_then(|i| line_tokens.get(i))
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let next_w = line_tokens
        .get(token_idx + 1)
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    let mut clues = Vec::new();
    if matches!(prev_w.as_str(), "to") {
        clues.push("跟在 to 后构成不定式（表目的或动作）");
    } else if matches!(prev_w.as_str(), "can" | "could" | "will" | "would" | "should" | "may" | "might" | "must") {
        clues.push("紧接情态动词后，作动词原形");
    } else if matches!(prev_w.as_str(), "a" | "an" | "the" | "my" | "your" | "our" | "their" | "this" | "that") {
        clues.push("位于限定词后，常作名词或修饰语");
    } else if matches!(prev_w.as_str(), "am" | "is" | "are" | "was" | "were" | "been") {
        clues.push("位于 be 动词后，构成进行时、被动或表语");
    } else if matches!(next_w.as_str(), "to" | "for" | "with" | "from" | "of" | "in" | "on" | "at") {
        clues.push("后接介词，注意与后面介词的搭配方向");
    }

    if !clues.is_empty() {
        let mut note = format!("💡 句法线索：{}。", clues.join("；"));
        if !grammar_focus.is_empty() {
            let short_gf = grammar_focus.split('(').next().unwrap_or("").trim();
            if !short_gf.is_empty() {
                note.push_str(&format!("（本曲重点：{}）", short_gf));
            }
        }
        res.context_note = note;
    }
    res
}
