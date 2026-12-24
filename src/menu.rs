use std::{env, io};

use crate::convert::Format;

const FORMATS: [Format; 2] = [Format::Jpg, Format::Png];

fn title(format: Format) -> String {
    format!("Convert to {}", format.label())
}

fn program() -> io::Result<String> {
    let path = env::current_exe()?;
    path.into_os_string()
        .into_string()
        .map_err(|path| io::Error::other(format!("{} is not valid text", path.display())))
}

#[cfg(windows)]
mod system {
    use windows_registry::CURRENT_USER;

    use super::*;

    const EXTENSIONS: [&str; 10] = [
        "avif", "bmp", "gif", "ico", "jpeg", "jpg", "png", "tif", "tiff", "webp",
    ];

    fn keys(format: Format) -> impl Iterator<Item = String> {
        let verb = format!("Converter.{}", format.extension());
        EXTENSIONS
            .iter()
            .map(|extension| format!("SystemFileAssociations\\.{extension}"))
            .chain(["Directory".to_owned()])
            .map(move |class| format!("Software\\Classes\\{class}\\shell\\{verb}"))
    }

    fn command(format: Format) -> io::Result<String> {
        Ok(format!(
            "\"{}\" --to {} \"%1\"",
            program()?,
            format.extension()
        ))
    }

    pub fn is_installed() -> bool {
        FORMATS.into_iter().all(|format| {
            keys(format).all(|key| {
                let saved = CURRENT_USER
                    .open(format!("{key}\\command"))
                    .and_then(|key| key.get_string(""));
                matches!((saved, command(format)), (Ok(saved), Ok(command)) if saved == command)
            })
        })
    }

    pub fn install() -> io::Result<()> {
        for format in FORMATS {
            for name in keys(format) {
                let key = CURRENT_USER.create(&name)?;
                key.set_string("", title(format))?;
                // Without this Explorer hides the entry when more than 15 files are selected.
                key.set_string("MultiSelectModel", "Player")?;
                key.create("command")?.set_string("", command(format)?)?;
            }
        }
        Ok(())
    }

    pub fn remove() -> io::Result<()> {
        for key in FORMATS.into_iter().flat_map(keys) {
            CURRENT_USER.remove_tree(key)?;
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod system {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use super::*;

    const MIME_TYPES: &str = "image/avif;image/bmp;image/gif;image/jpeg;image/png;image/tiff;\
        image/vnd.microsoft.icon;image/webp;inode/directory;";

    struct Entry {
        path: PathBuf,
        content: String,
    }

    /// One entry per format for each file manager that is installed.
    fn entries() -> io::Result<Vec<Entry>> {
        let data_dir = match env::var_os("XDG_DATA_HOME") {
            Some(dir) => PathBuf::from(dir),
            None => env::home_dir()
                .ok_or_else(|| io::Error::other("no home folder"))?
                .join(".local/share"),
        };
        let search_path = env::var_os("PATH").unwrap_or_default();
        let installed =
            |name: &str| env::split_paths(&search_path).any(|dir| dir.join(name).is_file());
        let program = program()?;

        let mut entries = Vec::new();
        for format in FORMATS {
            let (title, extension) = (title(format), format.extension());
            for manager in ["nautilus", "nemo"] {
                if installed(manager) {
                    let quoted = program.replace('\'', r"'\''");
                    entries.push(Entry {
                        path: data_dir.join(manager).join("scripts").join(&title),
                        content: format!("#!/bin/sh\nexec '{quoted}' --to {extension} \"$@\"\n"),
                    });
                }
            }
            for (manager, dir, content) in [
                (
                    "dolphin",
                    "kio/servicemenus",
                    dolphin_menu(&program, format),
                ),
                ("thunar", "Thunar/sendto", thunar_menu(&program, format)),
            ] {
                if installed(manager) {
                    let name = format!("converter-{extension}.desktop");
                    entries.push(Entry {
                        path: data_dir.join(dir).join(name),
                        content,
                    });
                }
            }
        }
        if entries.is_empty() {
            return Err(io::Error::other(
                "needs Nautilus, Nemo, Dolphin or Thunar for the right-click menu",
            ));
        }
        Ok(entries)
    }

    fn dolphin_menu(program: &str, format: Format) -> String {
        let (title, exec) = (title(format), exec_line(program, format));
        format!(
            "[Desktop Entry]\nType=Service\nX-KDE-ServiceTypes=KonqPopupMenu/Plugin\n\
             MimeType={MIME_TYPES}\nActions=convert;\n\n\
             [Desktop Action convert]\nName={title}\n{exec}\n"
        )
    }

    fn thunar_menu(program: &str, format: Format) -> String {
        let (title, exec) = (title(format), exec_line(program, format));
        format!("[Desktop Entry]\nType=Application\nName={title}\n{exec}\nMimeType={MIME_TYPES}\n")
    }

    /// Quoted as in https://specifications.freedesktop.org/desktop-entry-spec/latest/exec-variables.html
    fn exec_line(program: &str, format: Format) -> String {
        let quoted = program
            .replace('\\', r"\\\\")
            .replace('"', r#"\\""#)
            .replace('$', r"\\$")
            .replace('`', r"\\`")
            .replace('%', "%%");
        format!("Exec=\"{quoted}\" --to {} %F", format.extension())
    }

    pub fn is_installed() -> bool {
        entries().is_ok_and(|entries| {
            entries.iter().all(|entry| {
                fs::read_to_string(&entry.path).is_ok_and(|content| content == entry.content)
            })
        })
    }

    pub fn install() -> io::Result<()> {
        for Entry { path, content } in entries()? {
            fs::create_dir_all(path.parent().expect("entry is inside a folder"))?;
            fs::write(&path, content)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    }

    pub fn remove() -> io::Result<()> {
        entries()?
            .iter()
            .try_for_each(|entry| fs::remove_file(&entry.path))
    }
}

pub use system::{install, is_installed, remove};
