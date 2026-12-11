//! Game launchers the hub installs as Flatpaks from Flathub, and the disk
//! space they use: the app (`flatpak list`) and its data in `~/.var/app`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use koon_sys::{CommandSpec, home_dir, run, which};
use tracing::warn;

use koon_i18n::Lang;

const LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// A large Steam library takes a while to measure.
const SIZE_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Launcher {
    Steam,
    Heroic,
    Lutris,
    ProtonUpQt,
    Obs,
    Vesktop,
    Vlc,
}

impl Launcher {
    pub const ALL: [Self; 7] =
        [Self::Steam, Self::Heroic, Self::Lutris, Self::ProtonUpQt, Self::Obs, Self::Vesktop, Self::Vlc];

    pub const fn app_id(self) -> &'static str {
        match self {
            Self::Steam => crate::backend::STEAM_FLATPAK,
            Self::Heroic => "com.heroicgameslauncher.hgl",
            Self::Lutris => "net.lutris.Lutris",
            Self::ProtonUpQt => "net.davidotek.pupgui2",
            Self::Obs => "com.obsproject.Studio",
            Self::Vesktop => "dev.vencord.Vesktop",
            Self::Vlc => "org.videolan.VLC",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Steam => "Steam",
            Self::Heroic => "Heroic Games Launcher",
            Self::Lutris => "Lutris",
            Self::ProtonUpQt => "ProtonUp-Qt",
            Self::Obs => "OBS Studio",
            Self::Vesktop => "Vesktop",
            Self::Vlc => "VLC",
        }
    }

    /// A `koon-i18n` key.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Steam => "hub.launchers.steam",
            Self::Heroic => "hub.launchers.heroic",
            Self::Lutris => "hub.launchers.lutris",
            Self::ProtonUpQt => "hub.launchers.protonup",
            Self::Obs => "hub.launchers.obs",
            Self::Vesktop => "hub.launchers.vesktop",
            Self::Vlc => "hub.launchers.vlc",
        }
    }

    /// Commands a native (system image or package) install puts on `PATH`.
    const fn commands(self) -> &'static [&'static str] {
        match self {
            Self::Steam => &["steam"],
            Self::Heroic => &["heroic"],
            Self::Lutris => &["lutris"],
            Self::ProtonUpQt => &["protonup-qt", "pupgui2"],
            Self::Obs => &["obs"],
            Self::Vesktop => &["vesktop"],
            Self::Vlc => &["vlc"],
        }
    }

    /// An `Icons.named` name.
    pub const fn icon(self) -> &'static str {
        match self {
            Self::Obs | Self::Vlc => "video",
            Self::Vesktop => "apps",
            _ => "game",
        }
    }

    /// Its position in [`Self::ALL`].
    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn install_command(self) -> CommandSpec {
        CommandSpec::new("flatpak", &["install", "-y", "--noninteractive", "flathub", self.app_id()])
    }

    /// Removes the app from one installation. `--delete-data` is deliberately
    /// absent: games and saves stay in `~/.var/app`.
    pub fn uninstall_command(self, installation: &str) -> CommandSpec {
        let scope = match installation {
            "system" => "--system".to_owned(),
            "user" => "--user".to_owned(),
            other => format!("--installation={other}"),
        };
        CommandSpec::new("flatpak", &["uninstall", "-y", "--noninteractive", &scope, self.app_id()])
    }

    fn data_dir(self, home: &Path) -> PathBuf {
        home.join(".var/app").join(self.app_id())
    }
}

/// How one launcher is installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Flatpak installations holding it: `user`, `system` or a custom name.
    pub installations: Vec<String>,
    /// The app's size as `flatpak list` reports it, without shared runtimes.
    pub app_bytes: u64,
    /// Installed outside Flatpak.
    pub native: bool,
}

/// One entry per [`Launcher::ALL`].
pub type Statuses = [Status; 7];
/// Bytes under `~/.var/app` per launcher; `None` if it could not be measured.
pub type DataSizes = [Option<u64>; 7];

/// Parses a `flatpak list` size such as `349.9 MB` (SI units, `LC_ALL=C`,
/// with a no-break space).
fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))?;
    let number: f64 = text[..split].replace(',', ".").parse().ok()?;
    let scale = match text[split..].trim() {
        "byte" | "bytes" => 1.0,
        "kB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((number * scale) as u64)
}

/// Parses `flatpak list --app --columns=application,size,installation`.
fn parse_list(output: &str) -> Statuses {
    let mut statuses = Statuses::default();
    for line in output.lines() {
        let mut fields = line.split('\t').map(str::trim);
        let (Some(app), Some(size), Some(installation)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Some(launcher) = Launcher::ALL.into_iter().find(|l| l.app_id() == app) else { continue };
        let status = &mut statuses[launcher.index()];
        status.app_bytes = status.app_bytes.saturating_add(parse_size(size).unwrap_or(0));
        if !installation.is_empty() && !status.installations.iter().any(|i| i == installation) {
            status.installations.push(installation.to_owned());
        }
    }
    // The per-user copy is removed first; it needs no password.
    for status in &mut statuses {
        status.installations.sort_by_key(|i| i != "user");
    }
    statuses
}

/// Reads which launchers are installed. Without `flatpak` only native installs
/// are found.
pub async fn statuses(flatpak: bool) -> Result<Statuses, String> {
    let mut statuses = if flatpak {
        let args = ["list", "--app", "--columns=application,size,installation"];
        let out = run("flatpak", &args, LIST_TIMEOUT).await.map_err(|e| e.to_string())?;
        if !out.success() {
            return Err(format!("flatpak exited with {}: {}", out.code, out.detail()));
        }
        parse_list(&out.stdout)
    } else {
        Statuses::default()
    };
    for launcher in Launcher::ALL {
        statuses[launcher.index()].native = launcher.commands().iter().any(|c| which(c).is_some());
    }
    Ok(statuses)
}

/// Parses `du -s -B1` output: `bytes<TAB>path` per line.
fn parse_du(output: &str) -> Vec<(&str, u64)> {
    output
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter_map(|(bytes, path)| Some((path, bytes.trim().parse().ok()?)))
        .collect()
}

/// Measures each launcher's `~/.var/app` folder; a missing one is empty.
pub async fn data_sizes() -> DataSizes {
    measure(&home_dir()).await
}

async fn measure(home: &Path) -> DataSizes {
    let mut sizes: DataSizes = [Some(0); 7];
    let present: Vec<(usize, String)> = Launcher::ALL
        .into_iter()
        .map(|l| (l.index(), l.data_dir(home)))
        .filter(|(_, dir)| dir.is_dir())
        .map(|(i, dir)| (i, dir.to_string_lossy().into_owned()))
        .collect();
    if present.is_empty() {
        return sizes;
    }
    // Symlinks (libraries on other drives) are not followed.
    let mut args = vec!["-s", "-B1", "--"];
    args.extend(present.iter().map(|(_, dir)| dir.as_str()));
    // du exits non-zero on an unreadable file but still prints the totals.
    let output = match run("du", &args, SIZE_TIMEOUT).await {
        Ok(out) => out.stdout,
        Err(err) => {
            warn!("cannot measure app data: {err}");
            String::new()
        }
    };
    let measured = parse_du(&output);
    for (index, dir) in &present {
        sizes[*index] = measured.iter().find(|(path, _)| path == dir).map(|(_, bytes)| *bytes);
    }
    sizes
}

/// `1.5 GB` or `320 MB`, with the language's decimal separator.
pub fn format_size(bytes: u64, lang: Lang) -> String {
    if bytes >= 1_000_000_000 {
        lang.decimal(&format!("{:.1} GB", bytes as f64 / 1e9))
    } else {
        // Anything present reads as at least 1 MB.
        format!("{} MB", bytes.div_ceil(1_000_000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flatpak_sizes() {
        assert_eq!(parse_size("349.9\u{a0}MB"), Some(349_900_000));
        assert_eq!(parse_size("4,0\u{a0}MB"), Some(4_000_000));
        assert_eq!(parse_size("1.2 GB"), Some(1_200_000_000));
        assert_eq!(parse_size("512 bytes"), Some(512));
        assert_eq!(parse_size("1.0\u{a0}kB"), Some(1000));
        assert_eq!(parse_size("?"), None);
        assert_eq!(parse_size("12 parsecs"), None);
    }

    #[test]
    fn reads_installations_from_flatpak_list() {
        let out = "org.mozilla.firefox\t349.9\u{a0}MB\tsystem\n\
                   com.valvesoftware.Steam\t1.5\u{a0}MB\tsystem\n\
                   net.lutris.Lutris\t100\u{a0}MB\tsystem\n\
                   net.lutris.Lutris\t100\u{a0}MB\tuser\n\
                   garbage\n";
        let statuses = parse_list(out);
        assert_eq!(statuses[Launcher::Steam.index()].installations, ["system"]);
        assert_eq!(statuses[Launcher::Steam.index()].app_bytes, 1_500_000);
        assert_eq!(statuses[Launcher::Lutris.index()].installations, ["user", "system"]);
        assert_eq!(statuses[Launcher::Lutris.index()].app_bytes, 200_000_000);
        assert!(statuses[Launcher::Heroic.index()].installations.is_empty());
    }

    #[test]
    fn commands_name_the_installation_and_keep_data() {
        assert_eq!(
            Launcher::Heroic.install_command().display(),
            "flatpak install -y --noninteractive flathub com.heroicgameslauncher.hgl"
        );
        for (installation, flag) in
            [("system", "--system"), ("user", "--user"), ("games", "--installation=games")]
        {
            let command = Launcher::ProtonUpQt.uninstall_command(installation).display();
            assert_eq!(
                command,
                format!("flatpak uninstall -y --noninteractive {flag} net.davidotek.pupgui2")
            );
            assert!(!command.contains("delete-data"));
        }
        assert!(Launcher::ALL.iter().enumerate().all(|(i, l)| l.index() == i));
    }

    #[tokio::test]
    async fn measures_only_existing_data() {
        let home = std::env::temp_dir().join(format!("koon-hub-launchers-{}", std::process::id()));
        let data = Launcher::Lutris.data_dir(&home);
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("save"), vec![1u8; 100_000]).unwrap();
        let sizes = measure(&home).await;
        std::fs::remove_dir_all(&home).unwrap();
        assert!(sizes[Launcher::Lutris.index()].unwrap() >= 100_000);
        assert_eq!(sizes[Launcher::Steam.index()], Some(0));
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(0, Lang::En), "0 MB");
        assert_eq!(format_size(1, Lang::En), "1 MB");
        assert_eq!(format_size(320_000_000, Lang::En), "320 MB");
        assert_eq!(format_size(1_500_000_000, Lang::En), "1.5 GB");
        assert_eq!(format_size(1_500_000_000, Lang::Tr), "1,5 GB");
    }
}
