//! 语音转写文本的本地可用性判定：区分明确指令、环境闲聊/填充词以及其余
//! 文本。规则参考 DeskDive 的 `LocalDecider`，用于全双工语音输入时挡掉
//! 环境闲聊与填充词，避免把噪声自动发给模型。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Addressability {
    Command,
    Ignore,
    Uncertain,
}

fn normalized(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// 对转写文本做本地分类：`Ignore` 为填充词/环境闲聊，直接丢弃；
/// `Command` 为明确指令；其余为 `Uncertain`，开启自动发送时同样提交给模型。
pub fn classify(transcript: &str) -> Addressability {
    let text = normalized(transcript);
    let mut phrase = text.as_str();
    loop {
        let next = [
            "could you ",
            "can you ",
            "please ",
            "请",
            "帮我",
            "麻烦你",
            "麻烦",
            "然后",
            "接着",
        ]
        .iter()
        .find_map(|prefix| phrase.strip_prefix(prefix))
        .map(str::trim_start);
        match next {
            Some(rest) => phrase = rest,
            None => break,
        }
    }
    if chatter(phrase) {
        return Addressability::Ignore;
    }
    if instruction(phrase) {
        return Addressability::Command;
    }
    Addressability::Uncertain
}

fn chatter(phrase: &str) -> bool {
    matches!(
        phrase,
        "" | "uh"
            | "um"
            | "umm"
            | "hmm"
            | "hmmm"
            | "mmm"
            | "ah"
            | "oh"
            | "ok"
            | "okay"
            | "thanks"
            | "thank you"
            | "hello"
            | "hi"
            | "hey"
            | "yeah"
            | "yes"
            | "no"
            | "huh"
            | "嗯"
            | "嗯嗯"
            | "啊"
            | "哦"
            | "噢"
            | "呃"
            | "额"
            | "唔"
            | "唉"
            | "好的"
            | "好"
            | "谢谢"
            | "你好"
            | "喂"
            | "是的"
            | "对"
            | "行"
            | "然后"
            | "那个"
            | "这个"
            | "就是"
    ) || [
        "i ",
        "we ",
        "he ",
        "she ",
        "they ",
        "it ",
        "did you ",
        "background ",
        "hey guys",
        "how are you",
        "good morning",
        "good afternoon",
        "good evening",
        "nice weather",
        "the weather ",
        "thanks for watching",
        "thank you for watching",
        "please subscribe",
        "subscribe to",
        "like and subscribe",
        "我在",
        "他说",
        "她说",
        "他们说",
        "今天天气",
        "天气",
        "外面",
        "好像",
        "字幕",
        "不吝",
        "点赞订阅",
        "感谢观看",
        "感谢收看",
        "谢谢观看",
        "谢谢收看",
        "下期再见",
        "我们下期",
    ]
    .iter()
    .any(|prefix| phrase.starts_with(prefix))
}

fn instruction(phrase: &str) -> bool {
    if matches!(phrase, "停" | "停下" | "停一下" | "关" | "开") {
        return true;
    }
    const VERBS: &[&str] = &[
        "click",
        "open",
        "close",
        "launch",
        "scroll",
        "type",
        "press",
        "paste",
        "copy",
        "select",
        "switch",
        "drag",
        "move",
        "save",
        "delete",
        "stop",
        "cancel",
        "minimize",
        "maximize",
        "focus",
        "start",
        "run",
        "show",
        "hide",
        "play",
        "pause",
        "refresh",
        "search",
        "find",
        "send",
        "submit",
        "confirm",
        "quit",
        "exit",
        "restart",
        "screenshot",
        "write",
        "read",
        "explain",
        "translate",
        "summarize",
        "continue",
        "resume",
        "back",
    ];
    let first = phrase.split_whitespace().next().unwrap_or("");
    if VERBS.contains(&first) {
        return true;
    }
    [
        "double click ",
        "right click ",
        "点击",
        "双击",
        "右键",
        "打开",
        "关闭",
        "启动",
        "运行",
        "输入",
        "按下",
        "按一下",
        "滚动",
        "切换",
        "保存",
        "删除",
        "停止",
        "复制",
        "粘贴",
        "暂停",
        "继续",
        "取消",
        "确认",
        "发送",
        "提交",
        "新建",
        "创建",
        "修改",
        "编辑",
        "查看",
        "搜索",
        "查找",
        "播放",
        "调高",
        "调低",
        "放大",
        "缩小",
        "刷新",
        "返回",
        "上一页",
        "下一页",
        "截图",
        "截屏",
        "退出",
        "重启",
        "总结",
        "翻译",
        "解释",
        "看看",
        "写",
    ]
    .iter()
    .any(|verb| phrase.starts_with(verb))
}

/// 唤醒词门控（对齐 DeskDive 的 `addressed`）：`wake_word` 为空表示不启用，
/// 直接返回去掉首尾空白的转写；非空时要求转写以任一唤醒词开头（多个唤醒词用
/// 逗号、顿号或分号分隔），英文大小写不敏感，中文可直接接指令，英文需在唤醒词
/// 后有空白、标点或结束。匹配成功返回去掉唤醒词及其后分隔符的剩余指令文本，
/// 不匹配返回 `None`。
pub fn strip_wake_word<'a>(transcript: &'a str, wake_word: &str) -> Option<&'a str> {
    let text = transcript.trim_start();
    let words: Vec<&str> = wake_word
        .split([',', '，', '、', ';', '；', '\n'])
        .map(str::trim)
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() {
        return Some(text);
    }
    let separator = |c: char| c.is_whitespace() || ",:;，：；。.!！?？、".contains(c);
    words
        .iter()
        .filter_map(|word| {
            let prefix = text.get(..word.len())?;
            let rest = &text[word.len()..];
            (prefix.eq_ignore_ascii_case(word)
                && (!word.is_ascii() || rest.is_empty() || rest.starts_with(separator)))
            .then(|| rest.trim_start_matches(separator))
        })
        .min_by_key(|rest| rest.len())
}

#[cfg(test)]
mod tests {
    use super::{classify, strip_wake_word, Addressability};

    #[test]
    fn fillers_and_ambient_chatter_are_ignored() {
        for text in [
            "",
            "   ",
            "嗯",
            "好的",
            "谢谢",
            "uh",
            "the weather is nice",
            "我在看手机",
            "他说等会儿再走",
            "谢谢观看",
            "请不吝点赞订阅",
        ] {
            assert_eq!(classify(text), Addressability::Ignore, "{text:?}");
        }
    }

    #[test]
    fn clear_commands_are_recognized() {
        for text in [
            "打开设置页面",
            "请帮我关闭窗口",
            "看看这个文件",
            "click the button",
            "停止",
            "停",
            "然后保存",
            "调高音量",
        ] {
            assert_eq!(classify(text), Addressability::Command, "{text:?}");
        }
    }

    #[test]
    fn other_sentences_stay_uncertain() {
        for text in ["今天下午三点开会", "这个文件很有意思", "下周三见客户"] {
            assert_eq!(classify(text), Addressability::Uncertain, "{text:?}");
        }
    }

    #[test]
    fn wake_word_is_optional_and_strips_leading_phrase() {
        // 空唤醒词不启用门控。
        assert_eq!(strip_wake_word(" 打开设置 ", ""), Some("打开设置 "));
        assert_eq!(
            strip_wake_word("open settings", "   "),
            Some("open settings")
        );
        // 中文唤醒词可直接跟指令，也可带标点/空格。
        assert_eq!(strip_wake_word("小舰打开设置", "小舰"), Some("打开设置"));
        assert_eq!(strip_wake_word("小舰，打开设置", "小舰"), Some("打开设置"));
        assert_eq!(strip_wake_word(" 小舰 打开设置", "小舰"), Some("打开设置"));
        // 只有唤醒词时返回空指令。
        assert_eq!(strip_wake_word("小舰", "小舰"), Some(""));
        // 英文大小写不敏感，但要求词边界。
        assert_eq!(
            strip_wake_word("Hey Wunder, click OK", "hey wunder"),
            Some("click OK")
        );
        assert_eq!(strip_wake_word("heyyou click", "hey"), None);
        assert_eq!(strip_wake_word("heyclick", "hey"), None);
        // 未以唤醒词开头直接忽略。
        assert_eq!(strip_wake_word("打开设置", "小舰"), None);
        // 多个唤醒词（逗号/顿号分隔）命中任意一个。
        assert_eq!(strip_wake_word("舰长，截图", "小舰、舰长"), Some("截图"));
        assert_eq!(strip_wake_word("小舰 截图", "小舰, 舰长"), Some("截图"));
        // 多词前缀同时命中时取最长唤醒词（剩余指令最短）。
        assert_eq!(strip_wake_word("hey 小舰", "hey, hey 小舰"), Some(""));
    }
}
