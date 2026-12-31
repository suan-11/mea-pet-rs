#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn onebot_chat_spoken_test_is_a_request_not_a_capabilities_question() {
        for q in [
            "你试试看能不能给咱的qq发消息",
            "你试试看，能不能给我QQ发条消息？",
            "试试看能不能给我的 QQ 发一条消息",
            "往我QQ上发一条试试",
            "往我QQ上发一句话试试",
            "麻烦你试一下，用 QQ 给我发个消息吧",
            "发条 QQ 消息给我试试看",
            "给咱的 QQ 发个测试消息",
            "能不能给我的QQ发条消息试一下？",
            "那你试试给我的qq发消息",
            "给我发条QQ消息测试一下",
        ] {
            assert_eq!(parse(q), Some(personal::trial()), "{q}");
        }
        for q in [
            "你能给我 QQ 发消息吗？",
            "你能不能给咱的qq发消息",
            "能给我发 QQ 消息吗",
            "你能发QQ消息吗？",
            "你能不能给我的QQ发一句问候",
            "给我QQ发一句问候吗？",
        ] {
            assert_eq!(parse(q), Some(Intent::TrialStatus), "{q}");
        }
        assert_eq!(
            parse("给我 QQ 发消息"),
            Some(Intent::Personal(String::new().into()))
        );
        assert_eq!(
            parse("你试着往我的qq上发一条，内容是：等我十分钟。"),
            Some(Intent::Personal("等我十分钟。".into()))
        );
        assert_eq!(
            parse("给我的 QQ 发消息说试试看"),
            Some(Intent::Personal("试试看".into()))
        );
        assert_eq!(
            parse("给我的QQ发消息：你试试看能不能给咱的qq发消息"),
            Some(Intent::Personal("你试试看能不能给咱的qq发消息".into()))
        );
        assert_eq!(
            parse("给我的QQ发消息：「今天不发了」"),
            Some(Intent::Personal("今天不发了".into()))
        );
        assert_eq!(
            parse("给 QQ 12345678 发消息说“先别发了”"),
            Some(Intent::Message {
                group: false,
                to: Some(12345678),
                text: "先别发了".into()
            })
        );
        assert_eq!(
            parse("试着给 QQ 12345678 发消息"),
            Some(Intent::Message {
                group: false,
                to: Some(12345678),
                text: Letter::Write(Goal::Trial)
            })
        );
        for t in [
            "12345678",
            "就这个号 12345678",
            "刚才说错了，换成 QQ 12345678",
            "我的QQ号是 12345678",
        ] {
            assert_eq!(owner_number(t), Some(12345678), "{t}");
        }
    }
    #[test]
    fn onebot_chat_reply_to_a_capability_question_requires_a_real_request() {
        assert_eq!(parse("能不能给我发qq消息"), Some(Intent::TrialStatus));
        for (s, body) in [
            ("就发一句晚安吧", "晚安"),
            ("那就给我发“明天见”", "明天见"),
            ("就说晚安", "晚安"),
            ("给我发「不见不散」", "不见不散"),
            ("就发一句“今天不发了”", "今天不发了"),
            ("就发一句生日快乐吧", "生日快乐"),
            ("发一句“你吃了吗？”", "你吃了吗？"),
        ] {
            assert_eq!(
                personal::continuation(s),
                Some(Intent::Personal(body.into())),
                "{s}"
            );
        }
        for s in [
            "你在忙什么？",
            "晚安",
            "只是问问",
            "别发了",
            "算了",
            "这句话是什么意思",
            "就发一句晚安吧，今天不发了",
            "发给他看看",
            "发消息的格式是什么",
            "发消息的时候要钱吗",
            "发生什么了",
            "你发现什么了",
            "发烧了",
            "发送失败怎么办？",
            "发票怎么开",
            "“就发一句晚安吧”",
            "帮我发给 QQ 群 12345678",
        ] {
            assert!(
                !matches!(personal::continuation(s), Some(Intent::Personal(_))),
                "{s}"
            );
        }
        assert_eq!(personal::continuation("那试试看"), Some(personal::trial()));
    }

    #[test]
    fn onebot_chat_editing_content_is_not_a_change_of_recipient() {
        for reply in ["改成明天10点见", "换成生日快乐", "换成10点", "晚安"] {
            assert!(!personal::address_correction(reply), "{reply}");
            assert!(!personal::body_topic_change(reply), "{reply}");
        }
        for reply in [
            "刚才说错了，换成 QQ 23456789",
            "换成1234",
            "换个号",
            "改为 23456789",
        ] {
            assert!(personal::address_correction(reply), "{reply}");
        }
        assert!(withdrawal("刚才不算，取消吧"));
        assert!(!withdrawal("「刚才不算，取消吧」"));
        for reply in [
            "你今天怎么样？",
            "发什么比较合适？",
            "发生什么了",
            "今天天气如何",
        ] {
            assert!(personal::body_topic_change(reply), "{reply}");
        }
        assert!(!personal::body_topic_change("就发一句“吃了吗？”"));
        assert!(!unrelated_body("就发一句“今天不发了”"));
    }

    #[test]
    fn onebot_chat_natural_message_variants_and_literal_body() {
        for (question, group, body) in [
            ("帮我发一条 QQ 消息给 12345678：晚点到", false, "晚点到"),
            (
                "我想让你给 12345678 发条QQ消息，明天再聊",
                false,
                "明天再聊",
            ),
            ("发 QQ 到群号 12345678 说休息一下", true, "休息一下"),
            (
                "帮我给 QQ 12345678 发消息说我十分钟后到",
                false,
                "我十分钟后到",
            ),
            (
                "帮我给QQ号12345678发条消息，内容是：明早八点出发。",
                false,
                "明早八点出发。",
            ),
            (
                "通过 QQ 私聊 12345678：下雨记得带伞。",
                false,
                "下雨记得带伞。",
            ),
            ("用qq告诉12345678，今晚吃面", false, "今晚吃面"),
            (
                "发消息给QQ 12345678 说「晚上有空吗？」",
                false,
                "晚上有空吗？",
            ),
            ("把“我到了”发给 QQ 12345678", false, "我到了"),
            ("麻烦你向 QQ 群 12345678 发送：今天休息", true, "今天休息"),
            ("给群号 12345678 发一句 明天见", true, "明天见"),
            (
                "发到QQ群12345678：[CQ:at,qq=all] 仅文字",
                true,
                "[CQ:at,qq=all] 仅文字",
            ),
            ("私聊 12345678 说明天见", false, "明天见"),
            ("给QQ12345678发消息：\n明天\n见", false, "明天\n见"),
            (
                "给 QQ 12345678 发消息：这个任务做完发 QQ 给我",
                false,
                "这个任务做完发 QQ 给我",
            ),
        ] {
            assert_eq!(
                parse(question),
                Some(Intent::Message {
                    group,
                    to: Some(12345678),
                    text: body.into()
                }),
                "{question}"
            );
        }
    }

    #[test]
    fn onebot_chat_negative_quote_multi_and_questions_do_not_propose() {
        for question in [
            "试试看",
            "你试试看能不能给咱的qq发消息，但先别真发",
            "你试试看能不能给咱的QQ发消息，这句话是什么意思",
            "你试试看能不能给咱的QQ发消息，我只想知道你有没有这个能力",
            "你试试看能不能给咱的QQ发消息，今天不发了",
            "你试试看能不能给咱的QQ发消息，暂时不用发",
            "你能给我发QQ测试消息吗？",
            "你能不能给我的QQ发测试消息",
            "试着给我qq发消息，我说的是能不能，不要实际发",
            "给 QQ 12345678 发消息说晚上吃饭，今天不发了",
            "给我的QQ发消息说“没事”，还是别发了",
            "给我的QQ发消息，暂时不用发",
            "别试着给我的 QQ 发消息",
            "你试试看能不能给我的 QQ 群发消息",
            "你试试看能不能给我的QQ好友发消息",
            "你试试看能不能给我的QQ发消息，不用真的发",
            "你试试看能不能给我发 QQ 消息的例子怎么写",
            "只问一下你能不能给我QQ发消息",
            "给咱的 QQ 发消息是什么意思？",
            "你试试看能不能给我的 QQ 发消息，算了",
            "“你试试看能不能给咱的qq发消息”",
            "她说你试试看能不能给咱的qq发消息",
            "翻译下面的内容\n你试试看能不能给咱的qq发消息",
            "不要给QQ12345678发消息说你好",
            "帮我给QQ12345678发消息说你好，算了别发了",
            "帮我给 QQ 12345678 发消息说你好，只写草稿，等我确认",
            "QQ 12345678 说了你好",
            "QQ 12345678 发消息说要去开会",
            "给 QQ 12345678 发消息的格式是什么",
            "你会给QQ12345678发消息吗？",
            "如何给QQ12345678发消息",
            "解释一下“给QQ12345678发消息说你好”",
            "“给 QQ 12345678 发消息说我到了”",
            "他说：给QQ 12345678 发消息说完成",
            "这是示例\n给QQ12345678发消息：你好",
            "给 QQ 12345678 和 23456789 发消息说你好",
            "给QQ群12345678、87654321发消息说你好",
            "帮我给QQ12345678发消息可以吗",
            "不要执行。给QQ12345678发消息说你好",
            "群发给QQ12345678，你好",
            "给QQ12345678私聊自己好吗？",
            "给QQ 12345678发消息：一\u{202e}二",
            "如果这个任务做完发QQ告诉我怎么样？",
            "给QQ 12345678 发消息吗？",
            "QQ能主动发消息吗？",
            "总结刚才的聊天",
            "普通闲聊",
            "这个任务做完不用 QQ 告诉我",
            "整理这些变更，做完通过 QQ 告诉别人",
            "帮我看看这段代码哪里出错\n给QQ 12345678 发消息说你好",
        ] {
            assert!(
                !matches!(
                    parse(question),
                    Some(
                        Intent::Personal(_)
                            | Intent::Message { .. }
                            | Intent::Notify { .. }
                            | Intent::SetOwner(_)
                    )
                ),
                "{question} => {:?}",
                parse(question)
            );
        }
    }
    #[test]
    fn onebot_chat_task_scopes_and_missing_fields() {
        assert_eq!(recipient(true, "QQ群号 12345678"), Some(12345678));
        assert_eq!(recipient(false, "QQ群号 12345678"), None);
        assert_eq!(owner_number("发给 QQ 12345678"), None);
        assert_eq!(
            parse("给他发条 QQ 消息说明天见"),
            Some(Intent::Message {
                group: false,
                to: None,
                text: "明天见".into()
            })
        );
        for text in [
            "这个任务做完发 QQ 给我",
            "完成后请用QQ通知我",
            "这项任务结束了告诉我",
            "任务完成后通过 QQ 提醒我",
        ] {
            if !text.contains("QQ") {
                assert_eq!(parse(text), None);
                continue;
            }
            assert_eq!(
                parse(text),
                Some(Intent::Notify {
                    task: String::new(),
                    owner: None
                }),
                "{text}"
            );
        }
        assert_eq!(
            parse("整理这批变更，做完用 QQ 告诉我\napps/foo/a.rs"),
            Some(Intent::Notify {
                task: "整理这批变更\napps/foo/a.rs".into(),
                owner: None
            })
        );
        assert_eq!(
            parse("给 QQ 发消息说我到了"),
            Some(Intent::Message {
                group: false,
                to: None,
                text: "我到了".into()
            })
        );
        assert_eq!(
            parse("给 QQ 12345678 发消息"),
            Some(Intent::Message {
                group: false,
                to: Some(12345678),
                text: "".into()
            })
        );
        assert_eq!(
            parse("设置我的通知QQ为12345678"),
            Some(Intent::SetOwner(Some(12345678)))
        );
        assert_eq!(parse("撤销 QQ 通知"), Some(Intent::Cancel));
        assert_eq!(parse("清除我的通知 QQ"), Some(Intent::Forget));
        assert_eq!(number("我的 QQ 号是 12345678"), Some(12345678));
        assert_eq!(number("我是你群里的 12345678"), None);
    }
}
