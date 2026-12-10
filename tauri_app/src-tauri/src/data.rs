use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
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
    #[serde(skip_deserializing)]
    pub vocabulary_focus: bool,
    #[serde(skip_deserializing)]
    pub vocabulary_review: bool,
}

impl Token {
    fn vocabulary_key(&self) -> Option<(String, String)> {
        if matches!(self.kind.as_str(), "punct" | "onomatopoeia") || self.cefr == "VOCAL"
            || !self.text.chars().any(char::is_alphabetic) {
            return None;
        }
        let text = self.text.to_lowercase();
        let lemma = if self.lemma.trim().is_empty() { text.clone() } else { self.lemma.trim().to_lowercase() };
        Some((lemma, text))
    }

    pub fn focus_for(&self, study_level: &str, song_level: Option<&str>) -> bool {
        level_rank(study_level).or_else(|| song_level.and_then(level_rank)).zip(level_rank(&self.cefr))
            .is_some_and(|(base, rank)| rank > base)
    }

    pub fn needs_review(&self, log: &StudyLog) -> bool {
        self.vocabulary_key().and_then(|(lemma, _)| log.words.get(&lemma))
            .is_some_and(WordStat::needs_review)
    }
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
    #[serde(skip_deserializing)]
    pub vocabulary: SongVocabulary,
}

const LEVELS: [&str; 6] = ["A1", "A2", "B1", "B2", "C1", "C2"];

pub fn level_rank(level: &str) -> Option<usize> {
    LEVELS.iter().position(|known| level.eq_ignore_ascii_case(known))
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SongVocabulary {
    pub level: Option<&'static str>,
    pub explanation: String,
}

impl SongAnalysis {
    fn refresh_vocabulary(&mut self, oxford: &HashMap<String, DictEntry>) {
        let mut distinct: BTreeMap<String, Option<usize>> = BTreeMap::new();
        for word in self.lines.iter().flat_map(|line| &line.tokens) {
            let Some((lemma, text)) = word.vocabulary_key() else { continue };
            let rank = oxford.get(&lemma).or_else(|| oxford.get(&text))
                .and_then(|entry| level_rank(&entry.cefr));
            distinct.entry(lemma).and_modify(|old| {
                if let Some(rank) = rank {
                    *old = Some(old.map_or(rank, |old| rank.min(old)));
                }
            }).or_insert(rank);
        }
        let mut counts = [0; LEVELS.len()];
        for rank in distinct.values().flatten() {
            counts[*rank] += 1;
        }
        let known = counts.iter().sum::<usize>();
        let unknown = distinct.len() - known;
        let mut cumulative = 0;
        let baseline = if known == 0 || known < unknown {
            None
        } else {
            counts.iter().position(|count| {
                cumulative += count;
                cumulative * 5 >= known * 4
            })
        };
        for word in self.lines.iter_mut().flat_map(|line| &mut line.tokens) {
            let Some((lemma, _)) = word.vocabulary_key() else { continue };
            word.cefr = distinct[&lemma].map_or("UNLISTED", |rank| LEVELS[rank]).into();
        }
        let breakdown = LEVELS.iter().zip(counts).filter(|(_, count)| *count > 0)
            .map(|(level, count)| format!("{level} {count}")).collect::<Vec<_>>().join("、");
        let mut explanation = format!("按本地 CEFR 核心词表统计，重复词按词元只计一次。\n已分级 {known} 个，未分级 {unknown} 个。");
        if !breakdown.is_empty() {
            explanation.push_str(&format!("\n分布：{breakdown}。"));
        }
        if let Some(base) = baseline {
            let level = LEVELS[base];
            explanation.push_str(&format!(
                "\n词汇参考 {level}。已分级词元中，{cumulative}/{known} 为 {level} 或以下。{level} 是达到 80% 的最低级别。"
            ));
        } else {
            explanation.push_str("\n词表覆盖不足，暂不估级。至少一半词元有等级时才估级。");
        }
        explanation.push_str("\n这是词汇参考。语速、唱法、语法和词在歌词里的具体义项可能影响实际难度。");
        self.vocabulary = SongVocabulary { level: baseline.map(|base| LEVELS[base]), explanation };
    }

    pub fn vocabulary_report(&self, study_level: &str, log: &StudyLog) -> String {
        let mut text = self.vocabulary.explanation.clone();
        if level_rank(study_level).is_some() {
            text.push_str(&format!("\n你的学习级别是 {study_level}。高于这一级的已分级词会高亮。"));
        } else if let Some(level) = self.vocabulary.level {
            text.push_str(&format!("\n学习级别未设置，暂以本曲词汇参考 {level} 标注重点词。"));
        }
        for (label, review) in [("重点词", false), ("待复习", true)] {
            let mut seen = HashSet::new();
            let samples: Vec<_> = self.lines.iter().flat_map(|line| &line.tokens)
                .filter(|word| if review { word.needs_review(log) } else { word.focus_for(study_level, self.vocabulary.level) })
                .filter(|word| word.vocabulary_key().is_some_and(|(lemma, _)| seen.insert(lemma)))
                .take(9).map(|word| word.text.as_str()).collect();
            if !samples.is_empty() {
                let more = if samples.len() > 8 { "等" } else { "" };
                text.push_str(&format!("\n{label}：{}{more}。", samples[..samples.len().min(8)].join("、")));
            }
        }
        text
    }
}

#[cfg(test)]
#[test]
fn vocabulary_estimate_and_highlights_use_the_same_verified_lemmas() {
    let oxford = [("i", "A1"), ("a", "A1"), ("book", "A2"), ("notice", "B1"), ("remarkable", "B2")]
        .into_iter().map(|(word, level)| (word.into(), DictEntry { cefr: level.into(), ..DictEntry::default() }))
        .collect();
    let mut analysis: SongAnalysis = serde_json::from_value(serde_json::json!({
        "lines": [{"time": 0, "tokens": [
            {"text":"I"}, {"text":"a"}, {"text":"book"}, {"text":"books", "lemma":"book"},
            {"text":"noticed", "lemma":"notice"}, {"text":"remarkable"}, {"text":"unlisted", "cefr":"ADVANCED"},
            {"text":"ooh", "type":"onomatopoeia"}, {"text":".", "type":"punct"}
        ]}]
    })).unwrap();
    analysis.refresh_vocabulary(&oxford);
    assert_eq!(analysis.vocabulary.level, Some("B1"));
    assert!(analysis.vocabulary.explanation.contains("4/5 为 B1 或以下"));
    assert!(analysis.vocabulary.explanation.contains("未分级 1 个"));
    assert_eq!(analysis.lines[0].tokens.iter().filter(|t| t.focus_for("B1", analysis.vocabulary.level))
        .map(|t| t.text.as_str()).collect::<Vec<_>>(), ["remarkable"]);
    assert!(!analysis.lines[0].tokens[2].focus_for("B1", analysis.vocabulary.level));
    assert!(analysis.lines[0].tokens[2].focus_for("A1", analysis.vocabulary.level));
    assert_eq!(analysis.lines[0].tokens[6].cefr, "UNLISTED");
    analysis.refresh_vocabulary(&HashMap::new());
    assert!(analysis.vocabulary.level.is_none());
    assert!(!analysis.lines[0].tokens.iter().any(|t| t.focus_for("", analysis.vocabulary.level)));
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
    pub duration: Option<f64>,
    #[serde(default, skip_serializing)]
    raw_lyrics: Option<String>,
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
    pub fn has_timed_lyrics(&self) -> bool {
        !self.analysis.lines.is_empty() && self.raw_lyrics.as_deref().is_none_or(|raw| {
            raw.lines().any(|line| {
                line.trim_start().strip_prefix('[').and_then(|rest| rest.split_once(':'))
                    .is_some_and(|(minutes, seconds)| !minutes.is_empty()
                        && minutes.bytes().all(|b| b.is_ascii_digit())
                        && seconds.as_bytes().first().is_some_and(u8::is_ascii_digit))
            })
        })
    }

    pub fn level_badge(&self) -> String {
        self.analysis.vocabulary.level.map_or("词汇暂未估级".into(), |level| format!("词汇参考 {level}"))
    }

    pub fn mp3_path(&self, media_dir: &Path) -> Option<PathBuf> {
        let url = self.audio_url.as_ref()?;
        let fname = Path::new(url).file_name()?;
        let p = media_dir.join(fname);
        if p.exists() { Some(p) } else { None }
    }
}

pub fn load_songs(media_dir: &Path, oxford: &HashMap<String, DictEntry>) -> Vec<Song> {
    let lib_path = media_dir.join("library.json");
    let Ok(raw) = fs::read_to_string(&lib_path) else {
        return Vec::new();
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, Song>>(&raw) else {
        return Vec::new();
    };
    let mut songs: Vec<Song> = map.into_values().collect();
    for song in &mut songs {
        song.analysis.lines.sort_by(|a, b| a.time.total_cmp(&b.time));
        song.analysis.refresh_vocabulary(oxford);
    }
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
        let plus_vocab = data_dir
            .parent()
            .and_then(|p| p.parent())
            .map(|root| root.join("addons").join("plus_pack").join("oxford_5000.json"));
        let candidates: Vec<(PathBuf, &'static str)> = plus_vocab
            .into_iter()
            .map(|p| (p, "Oxford5000"))
            .chain([
                (data_dir.join("oxford_5000.json"), "Oxford5000"),
                (data_dir.join("cefr_vocab.json"), "CEFRCore"),
            ])
            .collect();

        for (ox_path, src_label) in candidates {
            let Ok(raw) = fs::read_to_string(&ox_path) else {
                continue;
            };
            let Ok(map) = serde_json::from_str::<HashMap<String, OxfordRaw>>(&raw) else {
                continue;
            };
            for item in map.into_values() {
                let w = item.word.trim().to_lowercase();
                let cefr = item.cefr.trim().to_uppercase();
                if !w.is_empty() && oxford.get(&w).is_none_or(|old: &DictEntry| {
                    level_rank(&cefr).unwrap_or(usize::MAX) < level_rank(&old.cefr).unwrap_or(usize::MAX)
                }) {
                    let phon = if !item.phon_n_am.is_empty() {
                        item.phon_n_am
                    } else {
                        item.phon_br
                    };
                    oxford.insert(
                        w.clone(),
                        DictEntry {
                            word: w,
                            cefr,
                            phonetic: phon,
                            zh_explain: String::new(),
                            definition: item.definition,
                            source: src_label.into(),
                        },
                    );
                }
            }
            if !oxford.is_empty() {
                break;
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
    #[serde(default)]
    pub quiz_correct: u32,
    #[serde(default)]
    pub quiz_wrong: u32,
    #[serde(default)]
    pub quiz_last_seen: u64,
    #[serde(default)]
    pub mastered: bool,
}

impl WordStat {
    fn needs_review(&self) -> bool {
        let recent = now_ts().saturating_sub(self.last_seen) <= 30 * 86_400;
        (recent && self.count >= 3 && self.quiz_correct == 0)
            || (self.quiz_wrong >= 2 && self.quiz_wrong >= self.quiz_correct)
    }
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

    pub fn record_hover(&mut self, media_dir: &Path, word: &str, lemma: &str, zh: &str, phon: &str, song: &str) -> bool {
        let key = if lemma.is_empty() { word } else { lemma }.trim().to_lowercase();
        if key.len() <= 1 {
            return false;
        }
        let e = self.words.entry(key.clone()).or_insert_with(|| WordStat {
            word: word.to_string(),
            lemma: key,
            ..Default::default()
        });
        let before = e.needs_review();
        e.count = e.count.saturating_add(1);
        e.last_seen = now_ts();
        if !zh.is_empty() { e.zh = zh.to_string(); }
        if !phon.is_empty() { e.phonetic = phon.to_string(); }
        if !song.is_empty() { e.song = song.to_string(); }
        let changed = before != e.needs_review();
        self.save(media_dir);
        changed
    }

    pub fn record_quiz(&mut self, media_dir: &Path, lemma: &str, correct: bool) -> bool {
        let Some(word) = self.words.get_mut(lemma) else { return false };
        let before = word.needs_review();
        let count = if correct { &mut word.quiz_correct } else { &mut word.quiz_wrong };
        *count = count.saturating_add(1);
        word.quiz_last_seen = now_ts();
        let changed = before != word.needs_review();
        self.save(media_dir);
        changed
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
pub fn explain_line_fast(line: &LyricLine, grammar_focus: &str, study_level: &str, song_level: Option<&str>) -> String {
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
        if t.focus_for(study_level, song_level) && seen.insert(t.text.to_lowercase()) {
            let label = format!("{} ({})", t.text, t.cefr);
            hi.push(if t.definition.trim().is_empty() {
                label
            } else {
                format!("{label}：{}", t.definition.trim())
            });
        }
    }
    if !hi.is_empty() {
        notes.push(format!("本句词汇（词典参考）\n{}", hi.join("\n")));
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
        let plays = log.songs.get(&s.id).map(|x| x.plays).unwrap_or(0);

        if !kw.is_empty() {
            let hay = format!("{} {} {} {}", s.title, s.artist, s.grammar_focus, s.level_badge()).to_lowercase();
            if hay.contains(&kw) {
                score += 60;
                reasons.push("匹配你的点播关键词".to_string());
            }
        }

        if let Some(level) = s.analysis.vocabulary.level {
            if let Some((target, rank)) = level_rank(keyword).zip(level_rank(level)) {
                score += 30i32.saturating_sub(target.abs_diff(rank) as i32 * 10);
            }
            reasons.push(format!("歌词词汇参考 {level}"));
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
    #[serde(default)]
    pub study_ielts: String,
    #[serde(default)]
    pub user_profile: String,
    #[serde(default = "default_true")]
    pub auto_translate_on_startup: bool,
    #[serde(default = "default_font_size")]
    pub dock_font_size: u32,
    #[serde(default = "default_font_size")]
    pub card_font_size: u32,
    #[serde(default = "default_tip_font_size")]
    pub tip_font_size: u32,
    #[serde(default)]
    pub api_base_url: String,
    #[serde(default)]
    pub api_model: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_speed")]
    pub playback_speed: f32,
    #[serde(default)]
    pub auto_launch: bool,
    #[serde(default = "default_loop_mode")]
    pub loop_mode: String,
    #[serde(default)]
    pub windows: crate::window_preferences::WindowPreferences,
    #[serde(default)]
    pub lyric_offsets_ms: BTreeMap<String, i32>,
    #[serde(default)]
    pub lyric_dock: Option<crate::lyric_dock::Edge>,
    #[serde(default)]
    pub last_lyric_dock_edge: crate::lyric_dock::Edge,
    #[serde(default)]
    pub lyric_dock_monitor: Option<[i32; 2]>,
}

fn default_loop_mode() -> String {
    "list".into()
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
fn default_font_size() -> u32 {
    14
}
fn default_tip_font_size() -> u32 {
    13
}
fn default_speed() -> f32 {
    1.0
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            ai_mode: default_ai_mode(),
            quiz_enabled: true,
            volume: default_volume(),
            study_level: String::new(),
            study_style: String::new(),
            study_ielts: String::new(),
            user_profile: String::new(),
            auto_translate_on_startup: true,
            dock_font_size: default_font_size(),
            card_font_size: default_font_size(),
            tip_font_size: default_tip_font_size(),
            api_base_url: String::new(),
            api_model: String::new(),
            api_key: String::new(),
            playback_speed: default_speed(),
            auto_launch: false,
            loop_mode: default_loop_mode(),
            windows: Default::default(),
            lyric_offsets_ms: BTreeMap::new(),
            lyric_dock: None,
            last_lyric_dock_edge: Default::default(),
            lyric_dock_monitor: None,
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
        if !matches!(settings.ai_mode.as_str(), "off" | "api") {
            settings.ai_mode = default_ai_mode();
        }
        if !matches!(settings.loop_mode.as_str(), "list" | "shuffle" | "single" | "sentence") {
            settings.loop_mode = default_loop_mode();
        }
        if level_rank(&settings.study_level).is_none() {
            settings.study_level.clear();
        } else {
            settings.study_level.make_ascii_uppercase();
        }
        settings
    }

    pub fn save(&self, media_dir: &Path) {
        let _ = self.try_save(media_dir);
    }

    pub fn try_save(&self, media_dir: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        fs::create_dir_all(media_dir).map_err(|error| error.to_string())?;
        let pending = media_dir.join(format!("settings.{}.tmp", std::process::id()));
        fs::write(&pending, json).map_err(|error| error.to_string())?;
        fs::rename(pending, media_dir.join("settings.json")).map_err(|error| error.to_string())
    }
}

#[derive(Debug, Serialize)]
pub struct LevelAdvice {
    pub level: &'static str,
    pub reason: String,
}

pub fn valid_ielts(input: &str) -> bool {
    input.parse::<f32>().is_ok_and(|band| (0.0..=9.0).contains(&band) && (band * 2.0).fract() == 0.0)
}

pub fn ielts_advice(input: &str) -> Option<LevelAdvice> {
    if !valid_ielts(input) {
        return None;
    }
    let band: f32 = input.parse().ok()?;
    let level = if band >= 8.5 { "C2" } else if band >= 7.0 { "C1" }
        else if band >= 5.5 { "B2" } else if band >= 4.0 { "B1" } else { return None };
    Some(LevelAdvice { level, reason: format!("IELTS 总分 {band} 可参考 {level}，可按实际歌词理解情况调整。") })
}

pub fn practice_advice(study_level: &str, log: &StudyLog, dict: &DictionaryStore) -> Option<LevelAdvice> {
    let current = level_rank(study_level)?;
    let recent = now_ts().saturating_sub(90 * 86_400);
    let mut reviewed = [0u32; LEVELS.len()];
    let mut mastered = [0u32; LEVELS.len()];
    for (lemma, word) in &log.words {
        let attempts = u64::from(word.quiz_correct) + u64::from(word.quiz_wrong);
        if word.quiz_last_seen < recent || attempts < 2 {
            continue;
        }
        let Some(rank) = dict.oxford.get(lemma).and_then(|entry| level_rank(&entry.cefr)) else { continue };
        reviewed[rank] += 1;
        mastered[rank] += u32::from(u64::from(word.quiz_correct) * 5 >= attempts * 4);
    }
    if current > 0 && reviewed[current] >= 8 && mastered[current] * 5 < reviewed[current] * 3 {
        let level = LEVELS[current - 1];
        return Some(LevelAdvice { level, reason: format!("反复练过的 {} 个 {study_level} 词中，只有 {} 个的答对率达到 80%。可暂用 {level} 练歌词。", reviewed[current], mastered[current]) });
    }
    if let Some(next) = LEVELS.get(current + 1) {
        let (total, passed) = (reviewed[current + 1], mastered[current + 1]);
        if total >= 8 && passed * 5 >= total * 4 {
            return Some(LevelAdvice { level: next, reason: format!("反复练过的 {total} 个 {next} 词中，{passed} 个的答对率达到 80%。可试用 {next} 练歌词。") });
        }
    }
    None
}

#[cfg(test)]
#[test]
fn profile_advice_requires_multiple_distinct_recent_quiz_results() {
    let mut dict = DictionaryStore { oxford: HashMap::new(), cache: HashMap::new(), cache_path: PathBuf::new() };
    let mut log = StudyLog::default();
    for idx in 0..8 {
        let lemma = format!("term{idx}");
        dict.oxford.insert(lemma.clone(), DictEntry { cefr: "B2".into(), ..DictEntry::default() });
        log.words.insert(lemma, WordStat { count: 10, last_seen: now_ts(), ..WordStat::default() });
    }
    assert!(practice_advice("B1", &log, &dict).is_none());
    for word in log.words.values_mut() {
        word.quiz_correct = 2;
        word.quiz_last_seen = now_ts();
    }
    assert_eq!(practice_advice("B1", &log, &dict).unwrap().level, "B2");
    log.words.remove("term0");
    assert!(practice_advice("B1", &log, &dict).is_none());
    assert_eq!(ielts_advice("6.5").unwrap().level, "B2");
    assert!(ielts_advice("7.2").is_none());
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuizMatchPair {
    pub word: String,
    pub zh: String,
    pub lemma: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuizQuestion {
    pub kind: String, // "meaning" | "cloze" | "match"
    pub word: String,
    pub phonetic: String,
    pub song: String,
    pub options: Vec<String>,
    pub correct_idx: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloze_sentence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloze_translation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet_song_idx: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet_start_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet_end_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pairs: Vec<QuizMatchPair>,
    #[serde(skip_serializing)]
    pub lemma: String,
}

fn mask_word_in_line(line: &str, target: &str) -> Option<String> {
    if target.trim().is_empty() {
        return None;
    }
    let low_line = line.to_ascii_lowercase();
    let low_target = target.to_ascii_lowercase();
    let mut start = 0;
    while let Some(rel) = low_line[start..].find(&low_target) {
        let idx = start + rel;
        let end = idx + low_target.len();
        let before_ok = idx == 0
            || !low_line[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphabetic());
        let after_ok = end >= low_line.len()
            || !low_line[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic());
        if before_ok && after_ok {
            return Some(format!("{}_______{}", &line[..idx], &line[end..]).replace("_______", "______"));
        }
        start = end;
    }
    None
}

fn compact_zh(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut parts = trimmed
        .split(['；', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let joined = match (parts.next(), parts.next()) {
        (Some(a), Some(b)) if a.chars().count() + b.chars().count() <= 16 => format!("{a}；{b}"),
        (Some(a), _) => a.to_string(),
        _ => trimmed.to_string(),
    };
    let chars: Vec<char> = joined.chars().collect();
    if chars.len() > 20 {
        format!("{}…", chars[..19].iter().collect::<String>())
    } else {
        joined
    }
}

fn quiz_lyric_time_ms(seconds: f64, offset_ms: i32) -> u64 {
    (seconds * 1000.0 + f64::from(offset_ms)).round().max(0.0) as u64
}

fn build_cloze_quiz(
    candidates: &[&WordStat],
    dict: &DictionaryStore,
    songs: &[Song],
    media_dir: &Path,
    offsets: &BTreeMap<String, i32>,
    seed: usize,
) -> Option<QuizQuestion> {
    if songs.is_empty() {
        return None;
    }
    for offset_pick in 0..candidates.len().min(12) {
        let cand = candidates[(seed + offset_pick) % candidates.len()];
        let mut best_match: Option<(u8, usize, usize, String, String)> = None;
        for (s_idx, song) in songs.iter().enumerate() {
            let has_audio = song.has_timed_lyrics() && song.mp3_path(media_dir).is_some();
            let title_match = !cand.song.is_empty()
                && (song.title.eq_ignore_ascii_case(&cand.song)
                    || cand.song.to_lowercase().contains(&song.title.to_lowercase()));
            for (l_idx, line) in song.analysis.lines.iter().enumerate() {
                if line.raw_text.split_whitespace().count() < 3 {
                    continue;
                }
                let matched_tok = line.tokens.iter().find(|t| {
                    !matches!(t.kind.as_str(), "punct" | "onomatopoeia")
                        && t.text.chars().filter(|c| c.is_ascii_alphabetic()).count() >= 3
                        && (t.lemma.eq_ignore_ascii_case(&cand.lemma)
                            || t.text.eq_ignore_ascii_case(&cand.word)
                            || t.text.eq_ignore_ascii_case(&cand.lemma))
                });
                let Some(tok) = matched_tok else { continue };
                let Some(masked) = mask_word_in_line(&line.raw_text, &tok.text) else {
                    continue;
                };
                let score = u8::from(has_audio) * 2 + u8::from(title_match);
                if best_match.as_ref().is_none_or(|b| score > b.0) {
                    best_match = Some((score, s_idx, l_idx, tok.text.clone(), masked));
                }
                if score == 3 {
                    break;
                }
            }
            if best_match.as_ref().is_some_and(|b| b.0 == 3) {
                break;
            }
        }
        let Some((_, song_idx, line_idx, answer_surface, cloze_sentence)) = best_match else {
            continue;
        };
        let song = &songs[song_idx];
        let mut distractors: Vec<String> = Vec::new();
        for w in candidates {
            let surface = w.word.trim();
            if !surface.is_empty()
                && !surface.eq_ignore_ascii_case(&answer_surface)
                && !surface.eq_ignore_ascii_case(&cand.lemma)
                && !distractors.iter().any(|d| d.eq_ignore_ascii_case(surface))
            {
                distractors.push(surface.to_string());
                if distractors.len() >= 3 {
                    break;
                }
            }
        }
        if distractors.len() < 3 {
            for t in song.analysis.lines.iter().flat_map(|l| &l.tokens) {
                let s = t.text.trim();
                if t.kind != "punct"
                    && s.chars().all(|c| c.is_ascii_alphabetic())
                    && s.len() >= 3
                    && !s.eq_ignore_ascii_case(&answer_surface)
                    && !distractors.iter().any(|d| d.eq_ignore_ascii_case(s))
                {
                    distractors.push(s.to_lowercase());
                    if distractors.len() >= 3 {
                        break;
                    }
                }
            }
        }
        if distractors.len() < 3 {
            for w in dict.oxford.keys() {
                if w.len() >= 3
                    && w.chars().all(|c| c.is_ascii_alphabetic())
                    && !w.eq_ignore_ascii_case(&answer_surface)
                    && !distractors.iter().any(|d| d.eq_ignore_ascii_case(w))
                {
                    distractors.push(w.clone());
                    if distractors.len() >= 3 {
                        break;
                    }
                }
            }
        }
        for fb in ["settle", "wander", "whisper", "promise"] {
            if distractors.len() >= 3 {
                break;
            }
            if !fb.eq_ignore_ascii_case(&answer_surface)
                && !distractors.iter().any(|d| d.eq_ignore_ascii_case(fb))
            {
                distractors.push(fb.to_string());
            }
        }

        let correct_idx = (seed + offset_pick) % 4;
        let mut options = Vec::with_capacity(4);
        let mut d_i = 0;
        for i in 0..4 {
            if i == correct_idx {
                options.push(answer_surface.clone());
            } else {
                options.push(distractors.get(d_i).cloned().unwrap_or_else(|| "linger".into()));
                d_i += 1;
            }
        }

        let (snippet_song_idx, snippet_start_ms, snippet_end_ms) =
            if song.has_timed_lyrics() && song.mp3_path(media_dir).is_some() {
                let offset = offsets.get(&song.id).copied().unwrap_or(0).clamp(-30_000, 30_000);
                let line_t = quiz_lyric_time_ms(song.analysis.lines[line_idx].time, offset);
                let start = line_t.saturating_sub(250);
                let next_t = song.analysis.lines[line_idx + 1..]
                    .iter()
                    .map(|l| quiz_lyric_time_ms(l.time, offset))
                    .find(|t| *t > line_t + 900);
                let end = next_t
                    .map(|nt| nt.saturating_add(300))
                    .unwrap_or(start + 5000)
                    .clamp(start + 2200, start + 7500);
                (Some(song_idx), Some(start), Some(end))
            } else {
                (None, None, None)
            };

        return Some(QuizQuestion {
            kind: "cloze".into(),
            word: answer_surface,
            phonetic: cand.phonetic.clone(),
            song: song.title.clone(),
            options,
            correct_idx,
            cloze_sentence: Some(cloze_sentence),
            cloze_translation: Some(compact_zh(&cand.zh)),
            snippet_song_idx,
            snippet_start_ms,
            snippet_end_ms,
            pairs: Vec::new(),
            lemma: cand.lemma.clone(),
        });
    }
    None
}

fn build_match_quiz(candidates: &[&WordStat], seed: usize) -> Option<QuizQuestion> {
    let mut selected: Vec<QuizMatchPair> = Vec::new();
    let mut seen_words: HashSet<String> = HashSet::new();
    let mut seen_zh: HashSet<String> = HashSet::new();
    let n = candidates.len();
    if n < 3 {
        return None;
    }
    let start = seed % n.min(8);
    for step in 0..n {
        let w = candidates[(start + step) % n];
        let zh = compact_zh(&w.zh);
        if zh.is_empty()
            || !seen_words.insert(w.word.to_lowercase())
            || !seen_zh.insert(zh.clone())
        {
            continue;
        }
        selected.push(QuizMatchPair {
            word: w.word.clone(),
            zh,
            lemma: w.lemma.clone(),
        });
        if selected.len() == 3 {
            break;
        }
    }
    if selected.len() < 3 {
        return None;
    }
    Some(QuizQuestion {
        kind: "match".into(),
        word: selected[0].word.clone(),
        phonetic: String::new(),
        song: String::new(),
        options: Vec::new(),
        correct_idx: 0,
        cloze_sentence: None,
        cloze_translation: None,
        snippet_song_idx: None,
        snippet_start_ms: None,
        snippet_end_ms: None,
        pairs: selected,
        lemma: String::new(),
    })
}

pub fn generate_quiz(log: &StudyLog, dict: &DictionaryStore) -> Option<QuizQuestion> {
    generate_quiz_with_songs(log, dict, &[], Path::new(""), &BTreeMap::new(), 0)
}

pub fn generate_quiz_with_songs(
    log: &StudyLog,
    dict: &DictionaryStore,
    songs: &[Song],
    media_dir: &Path,
    offsets: &BTreeMap<String, i32>,
    quiz_turn: usize,
) -> Option<QuizQuestion> {
    let mut candidates: Vec<&WordStat> = log
        .words
        .values()
        .filter(|w| !w.mastered && !w.zh.trim().is_empty() && w.zh != "暂无释义" && !w.zh.contains("拟声词"))
        .collect();
    if candidates.is_empty() {
        candidates = log
            .words
            .values()
            .filter(|w| !w.zh.trim().is_empty() && w.zh != "暂无释义" && !w.zh.contains("拟声词"))
            .collect();
    }
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| a.quiz_last_seen.cmp(&b.quiz_last_seen)
        .then(b.count.cmp(&a.count)).then(a.lemma.cmp(&b.lemma)));
    let seed = (now_ts() as usize).wrapping_add(quiz_turn);

    match quiz_turn % 3 {
        0 => {
            if let Some(q) = build_cloze_quiz(&candidates, dict, songs, media_dir, offsets, seed) {
                return Some(q);
            }
            if let Some(q) = build_match_quiz(&candidates, seed) {
                return Some(q);
            }
        }
        1 => {
            if let Some(q) = build_match_quiz(&candidates, seed) {
                return Some(q);
            }
            if let Some(q) = build_cloze_quiz(&candidates, dict, songs, media_dir, offsets, seed) {
                return Some(q);
            }
        }
        _ => {}
    }

    let target = candidates[seed % candidates.len().min(8)];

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

    let correct_idx = seed % 4;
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
        kind: "meaning".into(),
        word: target.word.clone(),
        phonetic: target.phonetic.clone(),
        song: target.song.clone(),
        options,
        correct_idx,
        cloze_sentence: None,
        cloze_translation: None,
        snippet_song_idx: None,
        snippet_start_ms: None,
        snippet_end_ms: None,
        pairs: Vec::new(),
        lemma: target.lemma.clone(),
    })
}

#[cfg(test)]
#[test]
fn quiz_rotates_across_cloze_match_and_meaning_modes() {
    let dict = DictionaryStore { oxford: HashMap::new(), cache: HashMap::new(), cache_path: PathBuf::new() };
    let mut log = StudyLog::default();
    for (word, zh) in [
        ("settled", "安定下来"),
        ("wander", "漫步；游荡"),
        ("glimpse", "瞥见；短暂感受"),
    ] {
        log.words.insert(
            word.into(),
            WordStat {
                word: word.into(),
                lemma: word.into(),
                count: 4,
                zh: zh.into(),
                song: "Someone Like You".into(),
                ..WordStat::default()
            },
        );
    }
    let song: Song = serde_json::from_value(serde_json::json!({
        "id": "s1",
        "title": "Someone Like You",
        "artist": "Adele",
        "raw_lyrics": "[00:10.00]I heard that you're settled down",
        "analysis": {
            "lines": [{
                "time": 10.0,
                "raw_text": "I heard that you're settled down",
                "tokens": [
                    {"text": "I", "lemma": "i", "type": "word"},
                    {"text": "heard", "lemma": "hear", "type": "word"},
                    {"text": "that", "lemma": "that", "type": "word"},
                    {"text": "you're", "lemma": "you", "type": "word"},
                    {"text": "settled", "lemma": "settled", "type": "word"},
                    {"text": "down", "lemma": "down", "type": "word"}
                ]
            }]
        }
    }))
    .unwrap();
    let q_cloze = generate_quiz_with_songs(&log, &dict, &[song.clone()], Path::new("."), &BTreeMap::new(), 0).unwrap();
    assert_eq!(q_cloze.kind, "cloze");
    assert_eq!(q_cloze.cloze_sentence.as_deref(), Some("I heard that you're ______ down"));
    assert_eq!(q_cloze.options[q_cloze.correct_idx].to_lowercase(), "settled");

    let q_match = generate_quiz_with_songs(&log, &dict, &[song.clone()], Path::new("."), &BTreeMap::new(), 1).unwrap();
    assert_eq!(q_match.kind, "match");
    assert_eq!(q_match.pairs.len(), 3);

    let q_meaning = generate_quiz_with_songs(&log, &dict, &[song], Path::new("."), &BTreeMap::new(), 2).unwrap();
    assert_eq!(q_meaning.kind, "meaning");
    assert_eq!(q_meaning.options.len(), 4);
}

#[cfg(test)]
#[test]
fn dictionary_store_falls_back_to_clean_cefr_vocab_when_plus_pack_absent() {
    let base = std::env::temp_dir().join(format!("singlingo_clean_dict_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("backend").join("data");
    fs::create_dir_all(&data_dir).unwrap();
    fs::write(
        data_dir.join("cefr_vocab.json"),
        r#"{"serendipity":{"word":"serendipity","cefr":"C1","type":"noun"}}"#,
    )
    .unwrap();
    let store = DictionaryStore::load(&data_dir);
    let entry = store.oxford.get("serendipity").unwrap();
    assert_eq!(entry.cefr, "C1");
    assert_eq!(entry.source, "CEFRCore");
    let _ = fs::remove_dir_all(&base);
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
    _line_text: &str,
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
