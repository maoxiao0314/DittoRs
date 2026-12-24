use std::{
    env, fs,
    path::{Path, PathBuf},
    process,
};

use async_channel::Sender;
use clip_platform::{Config, Desktop as _, Error};
use clip_store::{backup, profile};
use gpui_kit::{AppContext, AsyncApp, PathPromptOptions, Result};

use crate::{Host, Message, i18n::settings as t};

#[derive(Clone)]
pub struct Paths {
    pub(crate) root: PathBuf,
    pub current: PathBuf,
    pub(crate) explicit: Option<PathBuf>,
    pub daemon: bool,
    pub(crate) owner_pid: u32,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub show: Option<bool>,
}

impl Paths {
    pub fn open() -> Result<Self> {
        let mut args = env::args_os().skip(1).peekable();
        let mut daemon = false;
        let mut directory = None;
        #[cfg(unix)]
        let mut show = None;
        while let Some(arg) = args.peek() {
            match arg.to_str() {
                Some("--daemon") if !daemon => daemon = true,
                Some("--data-dir") if directory.is_none() => {
                    args.next();
                    directory = Some(PathBuf::from(
                        args.next().ok_or(Error::Invalid(t::missing_dir()))?,
                    ));
                    continue;
                }
                #[cfg(unix)]
                Some(mode @ ("--show" | "--toggle")) if show.is_none() => {
                    show = Some(mode == "--toggle")
                }
                _ => break,
            }
            args.next();
        }
        let explicit = directory
            .or_else(profile::configured_root)
            .map(std::path::absolute)
            .transpose()?;
        let root = match &explicit {
            Some(root) => root.clone(),
            None => profile::default_root()?,
        };
        if let Some(action) = args.next() {
            let invalid = Error::Invalid(t::invalid_restore());
            if action != "--after-restore" {
                return Err(invalid.into());
            }
            let pid = args.next().and_then(|s| s.to_str()?.parse().ok());
            let name = args.next().and_then(|s| s.into_string().ok());
            let (Some(pid), Some(name), None) = (pid, name, args.next()) else {
                return Err(invalid.into());
            };
            Host::wait_for_exit(pid)?;
            profile::activate(&root, &name)?;
        }
        let current = profile::active(&root)?;
        Ok(Self {
            root,
            daemon,
            owner_pid: process::id(),
            current,
            explicit,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            show,
        })
    }

    fn restore(&self, file: &Path) -> Result<()> {
        let staged = profile::stage(&self.root, file)?;
        Config::parse(&fs::read_to_string(staged.path().join("config.toml"))?)?;
        let mut next = process::Command::new(env::current_exe()?);
        if self.daemon {
            next.arg("--daemon");
        }
        if let Some(path) = &self.explicit {
            next.arg("--data-dir").arg(path);
        }
        next.arg("--after-restore")
            .arg(self.owner_pid.to_string())
            .arg(
                staged
                    .path()
                    .file_name()
                    .ok_or(Error::Invalid(t::invalid_dir()))?,
            )
            .spawn()?;
        let _ = staged.keep();
        Ok(())
    }

    pub fn startup(&self, change: Option<bool>, ui: Sender<Message>, cx: &AsyncApp) {
        let path = self.explicit.clone();
        cx.background_spawn(async move {
            let status = (|| {
                if let Some(value) = change {
                    Host::set_startup(value, path.as_deref())?;
                }
                Host::startup_enabled(path.as_deref())
            })();
            let _ = ui.try_send(Message::StartupStatus(status));
        })
        .detach();
    }

    pub fn archive(&self, action: Archive, ui: Sender<Message>, cx: &mut AsyncApp) {
        let paths = self.clone();
        cx.spawn(async move |cx| {
            let result = paths.pick_and_run(action, &ui, cx).await;
            let _ = ui.try_send(Message::Archived(result));
        })
        .detach();
    }

    async fn pick_and_run(
        self,
        action: Archive,
        ui: &Sender<Message>,
        cx: &mut AsyncApp,
    ) -> Result<Completed> {
        let file = match action {
            Archive::Export => {
                let suggested = format!("DittoRs-{}.tar", jiff::Timestamp::now().as_second());
                cx.update(|cx| cx.prompt_for_new_path(&self.root, Some(&suggested)))
                    .await??
            }
            Archive::Restore => cx
                .update(|cx| {
                    cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some(t::restore_prompt().into()),
                    })
                })
                .await??
                .and_then(|mut paths| paths.pop()),
        };
        let _ = ui.try_send(Message::DialogClosed);
        let Some(file) = file else {
            return Ok(Completed::Cancelled);
        };
        cx.background_spawn(async move {
            match action {
                Archive::Export => {
                    let summary = backup::export(&self.current, &file)?;
                    Ok(Completed::Exported(t::export_done(
                        summary.blobs,
                        file.display(),
                    )))
                }
                Archive::Restore => {
                    self.restore(&file)?;
                    Ok(Completed::Restart)
                }
            }
        })
        .await
    }
}

#[derive(Clone, Copy)]
pub enum Archive {
    Export,
    Restore,
}

pub enum Completed {
    Cancelled,
    Exported(String),
    Restart,
}
