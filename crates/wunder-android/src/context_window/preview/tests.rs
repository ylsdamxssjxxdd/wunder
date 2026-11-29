use super::open;
use crate::MobileWindow;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, PhysicalSize, PlatformError};
use std::{path::Path, rc::Rc};

struct TestPlatform;

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}

fn click(ui: &MobileWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[test]
fn context_map_taps_open_details_and_return_to_map() {
    slint::platform::set_platform(Box::new(TestPlatform)).unwrap();
    let mut fonts = slint::fontique_012::shared_collection();
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../wunder-desktop/frontend/assets/fonts/MiSans-Regular.ttf");
    let families = fonts.register_fonts(std::fs::read(path).unwrap().into(), None);
    for family in [
        fontique::GenericFamily::SansSerif,
        fontique::GenericFamily::Monospace,
    ] {
        fonts.set_generic_families(family, families.iter().map(|(id, _)| *id));
    }
    let ui = MobileWindow::new().unwrap();
    ui.window().set_size(PhysicalSize::new(360, 780));
    open(&ui, "context");
    ui.show().unwrap();
    slint::platform::update_timers_and_animations();

    click(&ui, 180.0, 530.0);
    assert!(!ui.get_context_detail_open());

    // 手机上的手势路径：按下后手指一动就出提示（不等长按），抬手收起，
    // 且这次手势不会顺带打开详情。
    let button = PointerEventButton::Left;
    let at = LogicalPosition::new(180.0, 530.0);
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position: at, button });
    // 走够 8px 才算拖动，手指落点的手抖不能吃掉轻点。
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(220.0, 560.0),
    });
    assert!(ui.get_context_tip().open);
    assert_eq!(ui.get_context_tip().kind.as_str(), "free");
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position: at, button });
    assert!(!ui.get_context_tip().open);
    assert!(!ui.get_context_detail_open());

    // 按住不动：长按一下也要能看（手指按在小块上不出示任何字，只能靠提示）。
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position: at, button });
    std::thread::sleep(std::time::Duration::from_millis(240));
    slint::platform::update_timers_and_animations();
    assert!(ui.get_context_tip().open);
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position: at, button });
    assert!(!ui.get_context_tip().open);

    // 方块的位置跟实际宽高走，坐标从投影里取：布局一改，写死的像素就失效。
    let pick_tile = |pick: &dyn Fn(&crate::ContextTile) -> bool| -> crate::ContextTile {
        let tiles = ui.get_context_window_tiles();
        for index in 0..tiles.row_count() {
            let tile = tiles.row_data(index).expect("tile");
            if pick(&tile) {
                return tile;
            }
        }
        panic!("投影里没有要找的方块");
    };
    let item = pick_tile(&|tile| tile.kind.as_str() == "item");
    let item_at = (item.x + item.w / 2.0, item.y + item.h / 2.0);

    // 按住不放：提示卡报出这一块是什么，收起后不留痕迹（轻点才进详情）。
    ui.invoke_context_map_touch(item_at.0, item_at.1, 0);
    let tip = ui.get_context_tip();
    assert!(tip.open);
    assert_eq!(tip.kind.as_str(), "item");
    assert_eq!(tip.name.as_str(), item.name.as_str());
    ui.invoke_context_map_touch(item_at.0, item_at.1, 1);
    assert!(!ui.get_context_tip().open);
    assert!(!ui.get_context_detail_open());

    ui.invoke_context_map_touch(item_at.0, item_at.1, 2);
    assert!(ui.get_context_detail_open());
    assert_eq!(ui.get_context_detail_kind(), "item");
    assert_eq!(ui.get_context_detail_name(), item.name);
    click(&ui, 337.0, 27.0);
    assert!(!ui.get_context_detail_open());
    assert!(ui.get_context_window_open());

    let part = pick_tile(&|tile| tile.kind.as_str() == "part");
    ui.invoke_context_map_touch(part.x + part.w / 2.0, part.y + part.h / 2.0, 2);
    assert!(ui.get_context_detail_open());
    assert_eq!(ui.get_context_detail_kind(), "part");
    assert_eq!(ui.get_context_detail_slot(), part.slot);
    click(&ui, 337.0, 27.0);

    click(&ui, 96.0, 746.0);
    assert!(ui.get_context_detail_open());
    assert_eq!(ui.get_context_detail_kind(), "part");
    assert_eq!(ui.get_context_detail_slot(), 2);
    click(&ui, 60.0, 100.0);
    assert_eq!(ui.get_context_detail_row_open(), 0);
    click(&ui, 60.0, 100.0);
    assert_eq!(ui.get_context_detail_row_open(), -1);

    click(&ui, 337.0, 27.0);
    click(&ui, 27.0, 27.0);
    assert!(!ui.get_context_window_open());
}
