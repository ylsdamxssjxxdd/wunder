slint::include_modules!();

use slint::Model;

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    let tasks = std::rc::Rc::new(slint::VecModel::<TaskItem>::default());
    ui.set_tasks(tasks.clone().into());

    ui.on_add_task({
        let ui = ui.as_weak();
        let tasks = tasks.clone();
        move |title| {
            let title = title.trim().to_string();
            if title.is_empty() {
                return;
            }
            tasks.push(TaskItem {
                title: title.into(),
                done: false,
            });
            refresh(&ui, &tasks);
        }
    });

    ui.on_toggle_task({
        let ui = ui.as_weak();
        let tasks = tasks.clone();
        move |index| {
            let index = index.max(0) as usize;
            if let Some(mut task) = tasks.row_data(index) {
                task.done = !task.done;
                tasks.set_row_data(index, task);
                refresh(&ui, &tasks);
            }
        }
    });

    ui.on_remove_task({
        let ui = ui.as_weak();
        let tasks = tasks.clone();
        move |index| {
            let index = index.max(0) as usize;
            if index < tasks.row_count() {
                tasks.remove(index);
                refresh(&ui, &tasks);
            }
        }
    });

    refresh(&ui.as_weak(), &tasks);
    ui.run()
}

fn refresh(ui: &slint::Weak<AppWindow>, tasks: &slint::VecModel<TaskItem>) {
    let total = tasks.row_count();
    let done = (0..total)
        .filter(|index| tasks.row_data(*index).is_some_and(|task| task.done))
        .count();
    if let Some(ui) = ui.upgrade() {
        ui.set_status(format!("{done}/{total} 已完成").into());
    }
}
