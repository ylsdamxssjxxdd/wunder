use super::*;

fn entry(value: f64) -> Entry {
    Entry {
        value,
        tokens: value as i64,
        kind: TileKind::Item,
        slot: 1,
        tag: String::new(),
        name: String::new(),
        count: 0,
        item: 0,
        its: Vec::new(),
    }
}

#[test]
fn native_snapshot_maps_compaction_last_and_counts_its_tokens_once() {
    use wunder_server::context_window::{ContextItem, ContextPart};
    let native = crate::native::NativeContextWindow {
        window: 100_000,
        tokens: 3_600,
        parts: vec![
            ContextPart {
                kind: "compaction".into(),
                tokens: 600,
                items: vec![ContextItem {
                    tag: "summary".into(),
                    count: 1,
                    tokens: 600,
                    text: "old turns".into(),
                    ..Default::default()
                }],
            },
            ContextPart {
                kind: "system".into(),
                tokens: 3_000,
                items: vec![],
            },
        ],
        ..Default::default()
    };
    let record = Record::from_native(native);
    let slots: Vec<i32> = record.parts.iter().map(|part| part.slot).collect();
    assert_eq!(slots, [1, COMPACTION_SLOT]);
    assert_eq!(record.tokens, 3_600);
    assert!(record.compaction_summary().is_some());
}

#[test]
fn compaction_keeps_the_sixth_slot_and_only_calls_a_real_summary_a_summary() {
    let record = Record {
        window: 100_000,
        tokens: 8_000,
        parts: vec![
            PartRecord {
                slot: 5,
                tokens: 5_000,
                items: vec![],
            },
            PartRecord {
                slot: COMPACTION_SLOT,
                tokens: 3_000,
                items: vec![
                    ItemRecord {
                        tag: "summary".into(),
                        name: String::new(),
                        count: 1,
                        tokens: 2_400,
                    },
                    ItemRecord {
                        tag: "continuation".into(),
                        name: String::new(),
                        count: 1,
                        tokens: 600,
                    },
                ],
            },
        ],
        ..Default::default()
    };
    assert_eq!(record.compaction().map(|part| part.slot), Some(6));
    assert_eq!(
        record.compaction_summary().map(|item| item.tag.as_str()),
        Some("summary")
    );

    // A checkpoint with continuation rows only: the shells must not offer a
    // summary that does not exist.
    let continuation_only = Record {
        parts: vec![PartRecord {
            slot: COMPACTION_SLOT,
            tokens: 600,
            items: vec![ItemRecord {
                tag: "continuation".into(),
                name: String::new(),
                count: 1,
                tokens: 600,
            }],
        }],
        tokens: 600,
        window: 100_000,
        ..Default::default()
    };
    assert!(continuation_only.compaction().is_some());
    assert!(continuation_only.compaction_summary().is_none());
}

#[test]
fn squarify_covers_the_rect_without_overlap() {
    let entries = vec![entry(3000.0), entry(1000.0), entry(500.0), entry(200.0)];
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 200.0,
    };
    let laid = squarify(&entries, rect);
    assert_eq!(laid.len(), entries.len());
    for (a, _) in &laid {
        assert!(a.x >= -0.001 && a.y >= -0.001);
        assert!(a.x + a.w <= 800.001 && a.y + a.h <= 200.001);
    }
    for (index, (a, _)) in laid.iter().enumerate() {
        for (b, _) in laid.iter().skip(index + 1) {
            let overlap_x = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
            let overlap_y = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
            assert!(overlap_x <= 0.001 || overlap_y <= 0.001);
        }
    }
}

#[test]
fn tile_labels_are_bare_when_the_tile_cannot_hold_text() {
    let record = Record {
        window: 100_000,
        tokens: 20_000,
        parts: vec![PartRecord {
            slot: 2,
            tokens: 20_000,
            items: vec![],
        }],
        ..Default::default()
    };
    let tiles = layout(&record, 880.0, 232.0, true).tiles;
    assert!(!tiles.is_empty());
    assert!(tiles.iter().all(|tile| tile.w > 0.0 && tile.h > 0.0));
    assert!(tiles.iter().any(|tile| tile.kind == TileKind::Free));
}

#[test]
fn tiles_stay_inside_the_map_box() {
    let record = Record {
        window: 128_000,
        tokens: 58_200,
        parts: vec![
            PartRecord {
                slot: 1,
                tokens: 14_500,
                items: vec![ItemRecord {
                    tag: "prompt".into(),
                    name: String::new(),
                    count: 1,
                    tokens: 14_500,
                }],
            },
            PartRecord {
                slot: 2,
                tokens: 15_700,
                items: vec![
                    ItemRecord {
                        tag: "tool".into(),
                        name: "read_file".into(),
                        count: 1,
                        tokens: 6_200,
                    },
                    ItemRecord {
                        tag: "tool".into(),
                        name: "bash".into(),
                        count: 1,
                        tokens: 3_100,
                    },
                    ItemRecord {
                        tag: "tool".into(),
                        name: "web_search".into(),
                        count: 1,
                        tokens: 2_600,
                    },
                    ItemRecord {
                        tag: "tool".into(),
                        name: "write_file".into(),
                        count: 1,
                        tokens: 1_800,
                    },
                    ItemRecord {
                        tag: "tool".into(),
                        name: "list_dir".into(),
                        count: 1,
                        tokens: 1_400,
                    },
                    ItemRecord {
                        tag: "tool".into(),
                        name: "util1".into(),
                        count: 1,
                        tokens: 200,
                    },
                    ItemRecord {
                        tag: "tool".into(),
                        name: "util2".into(),
                        count: 1,
                        tokens: 200,
                    },
                    ItemRecord {
                        tag: "tool".into(),
                        name: "util3".into(),
                        count: 1,
                        tokens: 200,
                    },
                ],
            },
            PartRecord {
                slot: 3,
                tokens: 1_500,
                items: vec![ItemRecord {
                    tag: "image".into(),
                    name: String::new(),
                    count: 1,
                    tokens: 1_500,
                }],
            },
            PartRecord {
                slot: 4,
                tokens: 4_000,
                items: vec![
                    ItemRecord {
                        tag: "result".into(),
                        name: "read_file".into(),
                        count: 1,
                        tokens: 1_600,
                    },
                    ItemRecord {
                        tag: "result".into(),
                        name: "read_file".into(),
                        count: 1,
                        tokens: 800,
                    },
                    ItemRecord {
                        tag: "result".into(),
                        name: "web_search".into(),
                        count: 1,
                        tokens: 1_000,
                    },
                    ItemRecord {
                        tag: "result".into(),
                        name: "list_dir".into(),
                        count: 1,
                        tokens: 600,
                    },
                ],
            },
            PartRecord {
                slot: 5,
                tokens: 14_200,
                items: vec![
                    ItemRecord {
                        tag: "turn".into(),
                        name: String::new(),
                        count: 1,
                        tokens: 4_200,
                    },
                    ItemRecord {
                        tag: "turn".into(),
                        name: String::new(),
                        count: 2,
                        tokens: 3_600,
                    },
                    ItemRecord {
                        tag: "turn".into(),
                        name: String::new(),
                        count: 3,
                        tokens: 2_800,
                    },
                    ItemRecord {
                        tag: "turn".into(),
                        name: String::new(),
                        count: 4,
                        tokens: 1_800,
                    },
                    ItemRecord {
                        tag: "turn".into(),
                        name: String::new(),
                        count: 5,
                        tokens: 1_000,
                    },
                    ItemRecord {
                        tag: "turn".into(),
                        name: String::new(),
                        count: 6,
                        tokens: 800,
                    },
                ],
            },
        ],
        ..Default::default()
    };
    for (w, h) in [(880.0, 548.0), (416.0, 548.0), (432.0, 240.0)] {
        let laid = layout(&record, w, h, true);
        for tile in &laid.tiles {
            assert!(tile.x >= -0.001, "x={}", tile.x);
            assert!(tile.y >= -0.001, "y={}", tile.y);
            assert!(tile.x + tile.w <= 1.001, "x+w={}", tile.x + tile.w);
            assert!(tile.y + tile.h <= 1.001, "y+h={}", tile.y + tile.h);
            assert!(tile.w > 0.0 && tile.h > 0.0);
        }
        // The free remainder stays the last tile laid.
        let free = laid.tiles.last().expect("last tile");
        assert_eq!(free.kind, TileKind::Free);
    }
}

#[test]
fn token_counts_read_like_the_reference() {
    assert_eq!(fmt_k(8300), "8.3K");
    assert_eq!(fmt_k(992_000), "992K");
    assert_eq!(fmt_k(120_000), "120K");
    assert_eq!(fmt_k(1_000_000), "1M");
    assert_eq!(fmt_k(1_250_000), "1.25M");
    assert_eq!(fmt_k(0), "0");
}

#[test]
fn a_nearly_empty_window_keeps_its_band_floor_only() {
    let record = Record {
        window: 1_000_000,
        tokens: 8_300,
        parts: vec![
            PartRecord {
                slot: 1,
                tokens: 3_100,
                items: vec![ItemRecord {
                    tag: "prompt".into(),
                    name: String::new(),
                    count: 1,
                    tokens: 3_100,
                }],
            },
            PartRecord {
                slot: 2,
                tokens: 4_400,
                items: [
                    507, 466, 417, 322, 281, 260, 240, 220, 200, 180, 170, 160, 150, 140, 130, 120,
                    110, 100, 227,
                ]
                .iter()
                .enumerate()
                .map(|(i, tokens)| ItemRecord {
                    tag: "tool".into(),
                    name: format!("tool{i}"),
                    count: 1,
                    tokens: *tokens,
                })
                .collect(),
            },
            PartRecord {
                slot: 5,
                tokens: 748,
                items: vec![ItemRecord {
                    tag: "turn".into(),
                    name: String::new(),
                    count: 1,
                    tokens: 748,
                }],
            },
        ],
        ..Default::default()
    };
    let laid = layout(&record, 880.0, 232.0, true);
    // 0.83% of a 1M window is under the pixel floor: the parts keep the 36px
    // band and the free block keeps everything else, instead of the band being
    // eased up to a fifth of the map.
    let band = 36.0 / 880.0;
    let free = laid
        .tiles
        .iter()
        .find(|tile| tile.kind == TileKind::Free)
        .expect("free tile");
    assert!(
        (free.w as f64 - (1.0 - band)).abs() < 0.01,
        "free width {}",
        free.w
    );
    assert!(free.h > 0.99);
    for tile in laid.tiles.iter().filter(|tile| tile.kind != TileKind::Free) {
        assert!(
            tile.x as f64 + tile.w as f64 <= band + 0.001,
            "part outside the band: {} + {}",
            tile.x,
            tile.w
        );
    }
}

#[test]
fn the_free_block_covers_the_windows_remaining_share() {
    let record = Record {
        window: 128_000,
        tokens: 12_000,
        parts: vec![PartRecord {
            slot: 2,
            tokens: 12_000,
            items: vec![],
        }],
        ..Default::default()
    };
    let expected = 116_000.0 / 128_000.0;
    // Landscape cuts the band off the width, portrait off the height; the free
    // block's area is the remainder in both.
    for (width, height) in [(880.0, 232.0), (296.0, 520.0)] {
        let laid = layout(&record, width, height, true);
        let free = laid
            .tiles
            .iter()
            .find(|tile| tile.kind == TileKind::Free)
            .expect("free tile");
        let area = free.w as f64 * free.h as f64;
        assert!(
            (area - expected).abs() < 0.01,
            "{width}x{height}: free area {area}, remaining {expected}"
        );
    }
}

#[test]
fn portrait_and_landscape_keep_drillable_tiles_for_the_same_snapshot() {
    let make_item = |tokens| ItemRecord {
        tag: "tool".into(),
        tokens,
        ..Default::default()
    };
    let record = Record {
        window: 128_000,
        tokens: 12_000,
        parts: vec![
            PartRecord {
                slot: 1,
                tokens: 3_000,
                items: vec![],
            },
            PartRecord {
                slot: 2,
                tokens: 9_000,
                items: vec![
                    make_item(7_800),
                    make_item(1100),
                    make_item(60),
                    make_item(40),
                ],
            },
            PartRecord {
                slot: 3,
                tokens: 0,
                items: vec![],
            },
        ],
        ..Default::default()
    };
    for (width, height) in [(296.0, 520.0), (366.0, 650.0), (776.0, 190.0)] {
        let mobile = layout(&record, width, height, false);
        let desktop = layout(&record, width, height, true);
        assert!(mobile.tips.is_empty());
        assert_eq!(desktop.tips.len(), mobile.tiles.len());
        assert!(mobile.tiles.iter().any(|tile| tile.kind == TileKind::Item));
        assert!(mobile.tiles.iter().any(|tile| tile.kind == TileKind::More));
        assert!(mobile.tiles.iter().all(|tile| tile.slot != 3));
        assert_eq!(
            mobile.tiles.iter().map(|tile| tile.tokens).sum::<i64>(),
            record.window
        );
        for (tile, reference) in mobile.tiles.iter().zip(&desktop.tiles) {
            assert_eq!(
                [tile.x, tile.y, tile.w, tile.h],
                [reference.x, reference.y, reference.w, reference.h]
            );
            assert!(tile.x >= 0.0 && tile.y >= 0.0 && tile.w > 0.0 && tile.h > 0.0);
            assert!(tile.x + tile.w <= 1.000_001 && tile.y + tile.h <= 1.000_001);
        }
        let free = mobile.tiles.last().unwrap();
        assert_eq!(free.kind, TileKind::Free);
        assert_eq!(free.display_value(&record), "116K · 91%");
        assert_eq!(free.x == 0.0, height > width);
    }
}

#[test]
fn a_trailing_tiny_turn_keeps_the_part_split() {
    let turns = [51_731, 10_476, 9_913, 7_282, 4_959, 2_345, 1_699, 402];
    let record = Record {
        window: 400_000,
        tokens: turns.iter().sum(),
        parts: vec![PartRecord {
            slot: 5,
            tokens: turns.iter().sum(),
            items: turns
                .iter()
                .enumerate()
                .map(|(index, tokens)| ItemRecord {
                    tag: "turn".into(),
                    count: index as i64 + 1,
                    tokens: *tokens,
                    ..Default::default()
                })
                .collect(),
        }],
        ..Default::default()
    };
    let laid = layout(&record, 260.0, 505.0, true);
    let chat: Vec<_> = laid.tiles.iter().filter(|tile| tile.slot == 5).collect();
    assert!(
        chat.len() >= 6,
        "the part splits instead of staying one block: {chat:?}"
    );
    assert!(
        chat.iter().all(|tile| tile.kind != TileKind::Part),
        "no part-level block remains: {chat:?}"
    );
    for tile in &chat {
        assert!(
            tile.w * 260.0 >= 15.0 && tile.h * 505.0 >= 15.0,
            "every turn stays pointable: {tile:?}"
        );
    }
    assert_eq!(chat.iter().map(|tile| tile.tokens).sum::<i64>(), 88_807);
}

#[test]
fn a_long_tail_never_covers_more_than_the_named_rows() {
    let head = [
        5_268, 4_731, 4_238, 3_437, 2_999, 2_585, 2_542, 2_396, 2_265, 2_173, 2_042, 1_916,
    ];
    let mut items: Vec<ItemRecord> = head
        .iter()
        .enumerate()
        .map(|(index, tokens)| ItemRecord {
            tag: "result".into(),
            name: "read_file".into(),
            count: index as i64 + 1,
            tokens: *tokens,
        })
        .collect();
    for index in 0..269 {
        items.push(ItemRecord {
            tag: "result".into(),
            name: "execute_command".into(),
            count: index + 13,
            tokens: 400,
        });
    }
    let tokens: i64 = items.iter().map(|item| item.tokens).sum();
    let record = Record {
        window: 400_000,
        tokens,
        parts: vec![PartRecord {
            slot: 4,
            tokens,
            items,
        }],
        ..Default::default()
    };
    let laid = layout(&record, 388.0, 505.0, true);
    assert!(laid.tiles.iter().any(|tile| tile.kind == TileKind::More));
    assert!(laid.tiles.iter().any(|tile| tile.kind == TileKind::Item));
    let area: f64 = laid
        .tiles
        .iter()
        .map(|tile| (tile.w * 388.0) as f64 * (tile.h * 505.0) as f64)
        .sum();
    for tile in &laid.tiles {
        let share = (tile.w * 388.0) as f64 * (tile.h * 505.0) as f64 / area;
        assert!(
            tile.kind != TileKind::More || share <= 0.56,
            "the tail is bounded, share={share} {tile:?}"
        );
        assert!(
            (tile.w * 388.0 >= 15.0 && tile.h * 505.0 >= 15.0) || tile.kind == TileKind::More,
            "named rows stay pointable: {tile:?}"
        );
    }
    assert_eq!(
        laid.tiles
            .iter()
            .filter(|tile| tile.kind != TileKind::Free)
            .map(|tile| tile.tokens)
            .sum::<i64>(),
        tokens
    );
}

#[test]
fn only_a_known_positive_remainder_gets_a_free_tile() {
    let mut record = Record {
        window: 128_000,
        ..Default::default()
    };
    assert!(layout(&record, 296.0, 520.0, false).tiles.is_empty());
    record.tokens = 128_000;
    record.parts.push(PartRecord {
        slot: 1,
        tokens: record.tokens,
        items: vec![],
    });
    for window in [0, 128_000, 64_000] {
        record.window = window;
        let layout = layout(&record, 296.0, 520.0, false);
        assert_eq!(layout.tiles.len(), 1);
        assert_eq!(layout.tiles[0].kind, TileKind::Part);
        assert_eq!([layout.tiles[0].w, layout.tiles[0].h], [1.0, 1.0]);
    }
}

fn compaction_display(summary: bool) -> crate::native::NativeCompaction {
    crate::native::NativeCompaction {
        before_tokens: 96_400,
        after_estimate_tokens: 7_300,
        source_users: 9,
        source_assistants: 11,
        source_tools: 23,
        source_preview: "对比两种排期方案 · 统一发布窗口".into(),
        summary_preview: "## 摘要\n\n已确定周五上线，回归测试待完成。".into(),
        has_summary: summary,
    }
}

fn record_with(native: crate::native::NativeContextWindow, compacted: bool) -> Record {
    Record::from_native_with(native, compacted)
}

#[test]
fn an_uncompacted_request_spends_no_space_on_a_block() {
    let record = record_with(
        crate::native::NativeContextWindow {
            window: 128_000,
            tokens: 3_000,
            parts: vec![wunder_server::context_window::ContextPart {
                kind: "system".into(),
                tokens: 3_000,
                items: vec![],
            }],
            ..Default::default()
        },
        false,
    );
    assert!(record.compaction.is_none());
    assert!(!CompactionView::of(&record).visible);
}

#[test]
fn a_confirmed_summary_is_openable_and_keeps_its_counts() {
    let record = record_with(
        crate::native::NativeContextWindow {
            window: 128_000,
            tokens: 3_000,
            compaction: Some(compaction_display(true)),
            ..Default::default()
        },
        false,
    );
    let block = record.compaction.as_ref().expect("block");
    assert_eq!(block.mode, CompactionMode::Summary);
    assert!(block.openable);
    assert!(!block.from_snapshot);
    assert_eq!((block.before, block.after), (96_400, 7_300));
    assert_eq!((block.users, block.assistants, block.tools), (9, 11, 23));
    // The excerpt starts at the first real sentence: the Markdown heading the
    // card already shows in its own title is not repeated.
    assert_eq!(block.preview, "已确定周五上线，回归测试待完成。");
    assert_eq!(block.source_preview, "对比两种排期方案 · 统一发布窗口");

    let view = CompactionView::of(&record);
    assert!(view.visible && view.openable);
    assert_eq!(view.mode, "summary");
    assert_eq!(
        (view.before_text.as_str(), view.after_text.as_str()),
        ("96.4K", "7.3K")
    );
    // Without a recorded part six the swatch has no proportion to draw.
    assert_eq!(view.share, 0.0);
}

#[test]
fn a_continuation_only_compaction_never_offers_a_summary() {
    let record = record_with(
        crate::native::NativeContextWindow {
            window: 128_000,
            tokens: 3_000,
            compaction: Some(compaction_display(false)),
            ..Default::default()
        },
        false,
    );
    let block = record.compaction.as_ref().expect("block");
    assert_eq!(block.mode, CompactionMode::Continuation);
    assert!(!block.openable);
    assert_eq!(block.preview, "");
    assert_eq!(CompactionView::of(&record).mode, "continuation");
}

#[test]
fn a_thread_level_compaction_reports_only_what_it_knows() {
    let record = record_with(
        crate::native::NativeContextWindow {
            window: 128_000,
            tokens: 3_000,
            ..Default::default()
        },
        true,
    );
    let block = record.compaction.as_ref().expect("block");
    assert_eq!(block.mode, CompactionMode::Thread);
    assert!(!block.openable);
    // Nothing recorded what the manual compaction replaced: no invented
    // before/after pair and no counts.
    assert_eq!((block.before, block.after), (0, 0));
    assert_eq!((block.users, block.assistants, block.tools), (-1, -1, -1));
    let view = CompactionView::of(&record);
    assert_eq!(view.mode, "thread");
    assert_eq!(view.before_text, "");
    assert!(view.before_text.is_empty());
}

#[test]
fn an_old_snapshot_still_yields_its_in_memory_excerpt() {
    use wunder_server::context_window::{ContextItem, ContextPart};
    let record = record_with(
        crate::native::NativeContextWindow {
            window: 128_000,
            tokens: 5_000,
            parts: vec![
                ContextPart {
                    kind: "system".into(),
                    tokens: 2_600,
                    items: vec![],
                },
                ContextPart {
                    kind: "compaction".into(),
                    tokens: 2_400,
                    items: vec![ContextItem {
                        tag: "summary".into(),
                        count: 1,
                        tokens: 2_400,
                        text: "第一段摘要。\n第二段补充。".into(),
                        ..Default::default()
                    }],
                },
            ],
            ..Default::default()
        },
        false,
    );
    let block = record.compaction.as_ref().expect("block");
    assert_eq!(block.mode, CompactionMode::Summary);
    assert!(block.from_snapshot);
    assert!(block.openable);
    assert_eq!(block.preview, "第一段摘要。 第二段补充。");
    // The snapshot never recorded the replaced history's size.
    assert_eq!((block.before, block.after), (0, 0));
    let view = CompactionView::of(&record);
    assert_eq!(view.share, 0.48);
}

#[test]
fn preview_text_collapses_whitespace_and_cuts_on_a_character_boundary() {
    assert_eq!(preview_text("  a\n\n b\tc  ", 40), "a b c");
    assert_eq!(preview_text("## 标题\n\n正文开始", 40), "正文开始");
    let long = preview_text(&"汉".repeat(300), 8);
    assert_eq!(long.chars().count(), 9, "{long}");
    assert!(long.ends_with('…'));
}

#[test]
fn call_window_pages_instead_of_dropping_later_calls() {
    // No calls, one page of calls, and a list longer than a page: the rest
    // stays reachable behind the "more" line, so nothing is silently lost.
    assert_eq!(call_window(0, 1), (0, 0));
    assert_eq!(call_window(3, 1), (3, 0));
    assert_eq!(call_window(CALLS_PAGE, 1), (CALLS_PAGE, 0));
    assert_eq!(call_window(CALLS_PAGE + 1, 1), (CALLS_PAGE, 1));
    assert_eq!(call_window(45, 1), (20, 25));
    assert_eq!(call_window(45, 2), (40, 5));
    assert_eq!(call_window(45, 3), (45, 0));
    // A page count that never got set, or that ran past the end, still shows
    // the whole list rather than an empty one.
    assert_eq!(call_window(45, 0), (20, 25));
    assert_eq!(call_window(45, 99), (45, 0));
}
