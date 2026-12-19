//! 语音转写文本的本地可用性判定：区分明确指令、环境闲聊/填充词以及需要
//! 进一步确认的文本。规则参考 DeskDive 的 `LocalDecider`，用于全双工语音
//! 输入时挡掉噪声转写，避免把无意义内容自动发给模型。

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
/// `Command` 为明确指令；其余为 `Uncertain`，只进入输入框等待确认。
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
        "click", "open", "close", "launch", "scroll", "type", "press", "paste", "copy", "select",
        "switch", "drag", "move", "save", "delete", "stop", "cancel", "minimize", "maximize",
        "focus", "start", "run", "show", "hide", "play", "pause", "refresh", "search", "find",
        "send", "submit", "confirm", "quit", "exit", "restart", "screenshot", "write", "read",
        "explain", "translate", "summarize", "continue", "resume", "back",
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

#[cfg(test)]
mod tests {
    use super::{Addressability, classify};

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
}
