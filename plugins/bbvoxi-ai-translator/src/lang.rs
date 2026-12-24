//! 翻译语言清单与轻量语言检测。
//!
//! 语言用稳定的短代码标识（界面展示中文名），用户也可以填写自定义目标语言。
//! 语言检测只做「够用」的启发式：按文字系统（汉字/假名/谚文/西里尔）加权，
//! 拉丁字母语言用常见停用词打分；识别不出返回 `None`（调用方按保守策略处理）。

/// 内置语言（代码、中文名、英文名、给模型的提示名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    pub code: &'static str,
    pub name_zh: &'static str,
    pub name_en: &'static str,
}

/// 内置语言列表（顺序与界面下拉一致）。
pub const LANGUAGES: [Language; 12] = [
    Language {
        code: "zh-Hans",
        name_zh: "简体中文",
        name_en: "Simplified Chinese",
    },
    Language {
        code: "zh-Hant",
        name_zh: "繁体中文",
        name_en: "Traditional Chinese",
    },
    Language {
        code: "en",
        name_zh: "英语",
        name_en: "English",
    },
    Language {
        code: "ja",
        name_zh: "日语",
        name_en: "Japanese",
    },
    Language {
        code: "ko",
        name_zh: "韩语",
        name_en: "Korean",
    },
    Language {
        code: "fr",
        name_zh: "法语",
        name_en: "French",
    },
    Language {
        code: "de",
        name_zh: "德语",
        name_en: "German",
    },
    Language {
        code: "es",
        name_zh: "西班牙语",
        name_en: "Spanish",
    },
    Language {
        code: "ru",
        name_zh: "俄语",
        name_en: "Russian",
    },
    Language {
        code: "pt",
        name_zh: "葡萄牙语",
        name_en: "Portuguese",
    },
    Language {
        code: "vi",
        name_zh: "越南语",
        name_en: "Vietnamese",
    },
    Language {
        code: "th",
        name_zh: "泰语",
        name_en: "Thai",
    },
];

/// 下拉选择用的“自定义语言”哨兵值（不是真实语言代码）。
pub const CUSTOM_LANGUAGE: &str = "__custom__";

/// 按代码查内置语言。
pub fn by_code(code: &str) -> Option<Language> {
    LANGUAGES.iter().copied().find(|l| l.code == code)
}

/// 语言代码的中文显示名（未知代码原样返回）。
pub fn display_name(code: &str) -> String {
    by_code(code)
        .map(|l| l.name_zh.to_string())
        .unwrap_or_else(|| code.to_string())
}

/// 给模型的目标语言名：内置语言用英文名，自定义语言直接用用户填写的文本。
pub fn model_target(code: &str, custom: &str) -> String {
    if code == CUSTOM_LANGUAGE {
        let trimmed = custom.trim();
        if trimmed.is_empty() {
            "English".to_string()
        } else {
            trimmed.to_string()
        }
    } else {
        by_code(code)
            .map(|l| l.name_en.to_string())
            .unwrap_or_else(|| code.to_string())
    }
}

/// 语言代码归一化：常见别名（如 zh / zh-cn / zh-hans-cn）映射到内置代码。
pub fn normalize_code(raw: &str) -> String {
    let v = raw.trim();
    let lower = v.to_ascii_lowercase();
    match lower.as_str() {
        "zh" | "zh-cn" | "zh-hans" | "zh-hans-cn" | "zh-sg" | "chinese" => "zh-Hans".into(),
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" | "zh-hant-tw" | "zh-hant-hk" => "zh-Hant".into(),
        "en" | "en-us" | "en-gb" | "english" => "en".into(),
        "ja" | "ja-jp" | "jp" | "japanese" => "ja".into(),
        "ko" | "ko-kr" | "korean" => "ko".into(),
        "fr" | "fr-fr" | "french" => "fr".into(),
        "de" | "de-de" | "german" => "de".into(),
        "es" | "es-es" | "spanish" => "es".into(),
        "ru" | "ru-ru" | "russian" => "ru".into(),
        "pt" | "pt-pt" | "pt-br" | "portuguese" => "pt".into(),
        "vi" | "vi-vn" | "vietnamese" => "vi".into(),
        "th" | "th-th" | "thai" => "th".into(),
        _ => v.to_string(),
    }
}

/// 轻量语言检测结果：只检测到「足够确定」的少数语言，其余返回 None。
///
/// 支持：简体/繁体中文（区分但置信度保守）、日语（含假名）、韩语、俄语（西里尔）、
/// 泰语、越南语（带声调符号的拉丁字母）以及英语/法语/德语/西班牙语/葡萄牙语（停用词+特征字符）。
pub fn detect(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut han = 0usize;
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut cyrillic = 0usize;
    let mut thai = 0usize;
    let mut latin = 0usize;
    // 繁体特征字（出现频率高、且与简体明显不同的常用字）
    let mut traditional_hits = 0usize;
    for c in trimmed.chars() {
        let cp = c as u32;
        if (0x4E00..=0x9FFF).contains(&cp) {
            han += 1;
            if matches!(
                c,
                '這' | '個'
                    | '們'
                    | '來'
                    | '說'
                    | '國'
                    | '學'
                    | '開'
                    | '關'
                    | '會'
                    | '為'
                    | '與'
                    | '對'
                    | '時'
                    | '實'
                    | '現'
                    | '經'
                    | '過'
                    | '樣'
                    | '點'
                    | '麼'
                    | '還'
                    | '邊'
                    | '讓'
                    | '聽'
                    | '讀'
                    | '寫'
                    | '語'
                    | '譯'
                    | '體'
                    | '電'
                    | '腦'
            ) {
                traditional_hits += 1;
            }
        } else if (0x3040..=0x30FF).contains(&cp) || (0x31F0..=0x31FF).contains(&cp) {
            kana += 1;
        } else if (0xAC00..=0xD7AF).contains(&cp) || (0x1100..=0x11FF).contains(&cp) {
            hangul += 1;
        } else if (0x0400..=0x04FF).contains(&cp) {
            cyrillic += 1;
        } else if (0x0E00..=0x0E7F).contains(&cp) {
            thai += 1;
        } else if c.is_ascii_alphabetic() || (0x00C0..=0x024F).contains(&cp) {
            latin += 1;
        }
    }
    let total = han + kana + hangul + cyrillic + thai + latin;
    if total == 0 {
        return None;
    }
    // 假名 + 汉字：日语（只要出现假名，几乎可以确定是日语）
    if kana > 0 && kana * 10 >= total {
        return Some("ja".into());
    }
    if hangul > 0 && hangul * 2 >= total {
        return Some("ko".into());
    }
    if cyrillic > 0 && cyrillic * 2 >= total {
        return Some("ru".into());
    }
    if thai > 0 && thai * 2 >= total {
        return Some("th".into());
    }
    if han > 0 && han * 2 >= total {
        // 繁体：特征字占比足够高才判繁体，否则按简体处理（更常见）
        if traditional_hits >= 1 && traditional_hits * 4 >= han.max(1) {
            return Some("zh-Hant".into());
        }
        return Some("zh-Hans".into());
    }
    if latin > 0 && latin * 2 >= total {
        return detect_latin(trimmed);
    }
    None
}

fn detect_latin(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    // 越南语：独有的字母与声调符号（ă đ ơ ư 及下点/钩上等变音符）非常独特，
    // 不会与葡萄牙语/西班牙语的 â ê ô ã õ 混淆
    let vietnamese_fold = "ăđơưĂĐƠƯ";
    let vietnamese_tones = "ạảậẩẫắằẳẵặẹẻẽếềểễệỉịọỏốồổỗộớờởỡợụủứừửữựỳỵỷỹ";
    if lower
        .chars()
        .any(|c| vietnamese_fold.contains(c) || vietnamese_tones.contains(c))
    {
        return Some("vi".into());
    }
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return None;
    }
    // 各语言高辨识度停用词（避免互相重叠的短词，选取有区分度的）
    let en = [
        "the", "and", "is", "are", "to", "of", "in", "that", "it", "for", "with", "this", "you",
        "be", "not", "have", "was", "on", "what", "your",
    ];
    let fr = [
        "le", "la", "les", "et", "est", "un", "une", "des", "du", "que", "qui", "pour", "dans",
        "avec", "pas", "sur", "ce", "ne", "vous", "nous",
    ];
    let de = [
        "der", "die", "das", "und", "ist", "nicht", "ein", "eine", "mit", "zu", "den", "dem",
        "von", "sich", "auf", "für", "ich", "sie", "es", "wie",
    ];
    let es = [
        "el", "la", "los", "las", "y", "es", "un", "una", "que", "de", "en", "por", "para", "con",
        "no", "del", "se", "lo", "como", "más",
    ];
    let pt = [
        "o", "a", "os", "as", "e", "é", "um", "uma", "que", "de", "em", "por", "para", "com",
        "não", "do", "da", "se", "como", "mas",
    ];
    let score = |list: &[&str]| -> usize { words.iter().filter(|w| list.contains(w)).count() };
    let scores = [
        ("en", score(&en)),
        ("fr", score(&fr)),
        ("de", score(&de)),
        ("es", score(&es)),
        ("pt", score(&pt)),
    ];
    let mut best = ("en", 0usize);
    for (code, s) in scores {
        if s > best.1 {
            best = (code, s);
        }
    }
    if best.1 == 0 {
        return None;
    }
    // 西语/葡语容易互相混淆：用特征字符辅助判断
    let has_spanish = lower.chars().any(|c| "ñ¿¡áéíóú".contains(c));
    let has_portuguese = lower.chars().any(|c| "ãõçáéíóúâêô".contains(c));
    if best.0 == "es" && has_portuguese && !has_spanish {
        return Some("pt".into());
    }
    if best.0 == "pt" && has_spanish && !has_portuguese {
        return Some("es".into());
    }
    Some(best.0.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_languages_cover_required_twelve() {
        assert_eq!(LANGUAGES.len(), 12);
        let names: Vec<&str> = LANGUAGES.iter().map(|l| l.name_zh).collect();
        for expected in [
            "简体中文",
            "繁体中文",
            "英语",
            "日语",
            "韩语",
            "法语",
            "德语",
            "西班牙语",
            "俄语",
            "葡萄牙语",
            "越南语",
            "泰语",
        ] {
            assert!(names.contains(&expected), "缺少语言：{expected}");
        }
        for l in LANGUAGES {
            assert!(by_code(l.code).is_some());
            assert_eq!(display_name(l.code), l.name_zh);
            assert_eq!(model_target(l.code, ""), l.name_en);
        }
        // 自定义语言：模型直接使用用户填写的名称
        assert_eq!(model_target(CUSTOM_LANGUAGE, "阿拉伯语"), "阿拉伯语");
        assert_eq!(model_target(CUSTOM_LANGUAGE, "  "), "English");
        assert_eq!(display_name("xx"), "xx");
    }

    #[test]
    fn normalize_code_maps_common_aliases() {
        assert_eq!(normalize_code("zh"), "zh-Hans");
        assert_eq!(normalize_code("zh-CN"), "zh-Hans");
        assert_eq!(normalize_code("zh-TW"), "zh-Hant");
        assert_eq!(normalize_code("en-US"), "en");
        assert_eq!(normalize_code("ja-JP"), "ja");
        assert_eq!(normalize_code("pt-BR"), "pt");
        assert_eq!(normalize_code("custom-thing"), "custom-thing");
    }

    #[test]
    fn detect_handles_scripts_and_common_latin_languages() {
        assert_eq!(
            detect("今天下午三点我们一起开会讨论这个项目。").as_deref(),
            Some("zh-Hans")
        );
        assert_eq!(
            detect("這個項目我們明天開會討論，請大家準時參加。").as_deref(),
            Some("zh-Hant")
        );
        assert_eq!(detect("今日はいい天気ですね。").as_deref(), Some("ja"));
        assert_eq!(detect("안녕하세요 좋은 하루 되세요").as_deref(), Some("ko"));
        assert_eq!(detect("Привет как дела сегодня").as_deref(), Some("ru"));
        assert_eq!(detect("สวัสดีครับ วันนี้อากาศดี").as_deref(), Some("th"));
        assert_eq!(
            detect("Let's meet at 3 p.m. today to discuss this project.").as_deref(),
            Some("en")
        );
        assert_eq!(
            detect("This is the best day of the year with you").as_deref(),
            Some("en")
        );
        assert_eq!(
            detect("Le projet est dans la boîte pour vous").as_deref(),
            Some("fr")
        );
        assert_eq!(
            detect("Das ist nicht der beste Weg für uns").as_deref(),
            Some("de")
        );
        assert_eq!(
            detect("El proyecto es para la reunión de mañana").as_deref(),
            Some("es")
        );
        assert_eq!(
            detect("O projeto não é para amanhã com você").as_deref(),
            Some("pt")
        );
        assert_eq!(
            detect("Xin chào, hôm nay trời đẹp quá").as_deref(),
            Some("vi")
        );
        // 无法识别（纯数字/符号）返回 None
        assert_eq!(detect("12345 !!!"), None);
        assert_eq!(detect(""), None);
    }
}
