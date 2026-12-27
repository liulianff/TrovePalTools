use super::*;
use std::time::Duration;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Page {
    Main,
    #[default]
    Mods,
    Online,
    Launch,
    Settings,
    About,
}
impl Page {
    pub fn parse(s: &str) -> Self {
        match s {
            "main" => Self::Main,
            "online" => Self::Online,
            "launch" => Self::Launch,
            "settings" => Self::Settings,
            "about" => Self::About,
            _ => Self::Mods,
        }
    }
    pub fn nav(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Main => ("main", "refresh", "汉化更新", "Translations"),
            Self::Mods => ("mods", "mods", "模组管理", "Mod manager"),
            Self::Online => ("online", "download", "模组下载", "Mod downloads"),
            Self::Launch => ("launch", "spark", "模拟启动", "Launcher"),
            Self::Settings => ("settings", "gear", "设置", "Settings"),
            Self::About => ("about", "info", "关于", "About"),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    Idle,
    Running(u8),
    Success,
    Failed,
    Cancelled,
    Duplicate,
}

#[derive(Default)]
pub(super) struct GameSettings {
    pub language: usize,
    pub font: usize,
    pub imported: bool,
    pub downloaded: [bool; 4],
}

pub(super) struct Workflow {
    pub settings_tab: &'static str,
    pub install_target: &'static str,
    pub interval: &'static str,
    pub autostart: bool,
    pub games: [GameSettings; 3],
    pub checked_at: String,
    pub catalog_sort: &'static str,
    pub catalog_tag: &'static str,
    pub catalog_detail: bool,
    pub catalog_grid: bool,
    pub mods_grid: bool,
    pub mods_desc_scroll: ScrollHandle,
    pub catalog_desc_scroll: ScrollHandle,
    pub accel_game: bool,
    pub accel_captcha: bool,
    pub accel_running: bool,
    pub status: Status,
    pub job: Option<Task<()>>,
    pub fail_next: bool,
    pub online_empty: bool,
    pub online_selection: usize,
    pub launch_selection: usize,
    pub example_location: usize,
    pub reduced_motion: bool,
    pub update_channel: &'static str,
}

impl Default for Workflow {
    fn default() -> Self {
        Self {
            settings_tab: "general",
            install_target: "SteamLive",
            interval: "60",
            autostart: false,
            games: Default::default(),
            checked_at: check_time(),
            catalog_sort: "hot",
            catalog_tag: "all",
            catalog_detail: false,
            catalog_grid: false,
            mods_grid: false,
            mods_desc_scroll: ScrollHandle::new(),
            catalog_desc_scroll: ScrollHandle::new(),
            accel_game: true,
            accel_captcha: true,
            accel_running: false,
            status: Status::Idle,
            job: None,
            fail_next: false,
            online_empty: false,
            online_selection: 0,
            launch_selection: 0,
            example_location: 0,
            reduced_motion: false,
            update_channel: "auto",
        }
    }
}

impl ModDemo {
    pub(super) fn word(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.english {
            en
        } else {
            zh
        }
    }

    pub(super) fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page != page {
            self.work.job.take();
            self.work.status = Status::Idle;
            self.work.fail_next = false;
            self.page = page;
            self.dialog = None;
            cx.notify();
        }
    }

    pub(super) fn start_mock(&mut self, install: bool, cx: &mut Context<Self>) {
        if matches!(self.work.status, Status::Running(_)) {
            return;
        }
        let sample = &CATALOG[self.work.online_selection].0;
        let destination = Self::target_index(self.work.install_target);
        let fail = std::mem::take(&mut self.work.fail_next);
        if install && self.install_library().contains(sample.id) {
            self.work.status = Status::Duplicate;
            cx.notify();
            return;
        }
        self.work.status = Status::Running(0);
        let steps: &[u8] = if self.work.reduced_motion {
            &[100]
        } else {
            &[25, 50, 75, 100]
        };
        self.work.job = Some(cx.spawn(async move |this, cx| {
            for &pct in steps {
                cx.background_executor()
                    .timer(Duration::from_millis(220))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        this.work.status = if pct != 100 {
                            Status::Running(pct)
                        } else if fail {
                            Status::Failed
                        } else {
                            if install {
                                this.libraries[destination].install(sample);
                            }
                            if this.page == Page::Main {
                                this.work.checked_at = check_time();
                            }
                            Status::Success
                        };
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        cx.notify();
    }

    pub(super) fn status_label(&self) -> SharedString {
        match self.work.status {
            Status::Idle => self
                .word("就绪 · 不会修改本机", "Ready · no local changes")
                .into(),
            Status::Running(pct) => {
                format!("{} {pct}%", self.word("模拟进度", "Simulation")).into()
            }
            Status::Success => self.word("模拟完成", "Simulation complete").into(),
            Status::Failed => self
                .word(
                    "模拟失败，可以重试。",
                    "Simulated failure. Retry is available.",
                )
                .into(),
            Status::Cancelled => self.word("已取消模拟", "Simulation cancelled").into(),
            Status::Duplicate => self
                .word("这项模组已模拟安装", "This sample is already installed")
                .into(),
        }
    }

    pub(super) fn action(
        &self,
        p: &Palette,
        id: impl Into<ElementId>,
        label: &'static str,
        disabled: bool,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let button = widgets::button(id).label(label).small().render(p);
        if disabled {
            button.opacity(0.55)
        } else {
            button.on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
        }
    }

    pub(super) fn simulation_actions(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
        install: bool,
    ) -> Div {
        let running = matches!(self.work.status, Status::Running(_));
        if install {
            let sample = &CATALOG[self.work.online_selection].0;
            if self.install_library().contains(sample.id) {
                return h_flex().child(self.action(
                    p,
                    "show-installed",
                    self.word("在模组管理中查看", "View in mod manager"),
                    false,
                    move |this, window, cx| {
                        this.target = this.work.install_target;
                        this.clear_filters(window, cx);
                        this.detail = None;
                        let title = this.word(sample.title, sample.name);
                        this.search
                            .update(cx, |input, cx| input.set_value(title, window, cx));
                        this.go(Page::Mods, cx);
                    },
                    cx,
                ));
            }
        }
        let label = if self.work.status == Status::Failed {
            self.word("重试", "Retry")
        } else if install {
            self.word("模拟安装", "Simulate install")
        } else {
            self.word("检查示例版本", "Check sample version")
        };
        let empty = install && self.work.online_empty;
        h_flex()
            .flex_wrap()
            .gap_2()
            .child(self.action(
                p,
                "simulation-start",
                label,
                running || empty,
                move |this, _, cx| this.start_mock(install, cx),
                cx,
            ))
            .child(self.action(
                p,
                "simulation-fail",
                self.word("模拟失败", "Simulate failure"),
                running || empty,
                move |this, _, cx| {
                    this.work.fail_next = true;
                    this.start_mock(install, cx);
                },
                cx,
            ))
            .child(self.action(
                p,
                "simulation-cancel",
                self.word("取消", "Cancel"),
                !running,
                |this, _, cx| {
                    this.work.job.take();
                    this.work.status = Status::Cancelled;
                    cx.notify();
                },
                cx,
            ))
    }

    pub(super) fn launch_choice(&self) -> String {
        format!(
            "{}: {} / {}",
            self.word("示例选择", "Sample selection"),
            ["Sample A", "Sample B"][self.work.example_location],
            [
                self.word("默认", "Default"),
                self.word("窗口模式", "Windowed")
            ][self.work.launch_selection],
        )
    }
}
