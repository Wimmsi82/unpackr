//! Einstellungen mit ihren Standardwerten und ihre Ablage als Textdatei
//! mit einer Zeile `schlüssel=wert` je Einstellung.

use std::path::PathBuf;

use crate::placement;

/// Wohin entpackt wird. Die Zahlen sind die gespeicherten Werte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DestinationMode {
    SameFolder = 1,
    FixedFolder = 2,
    AskEveryTime = 3,
}

/// Wann ein umschließender Ordner entsteht. Die Zahlen sind die gespeicherten Werte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FolderMode {
    OnlyIfMultiple = 1,
    Always = 2,
    Never = 3,
}

/// Welches Datum der erzeugte Ordner bekommt. Die Zahlen sind die gespeicherten Werte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FolderDate {
    Current = 1,
    Archive = 2,
}

/// Alle Einstellungen des Programms.
#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub destination_mode: DestinationMode,
    pub destination_path: PathBuf,
    pub last_destination: Option<PathBuf>,
    pub folder_mode: FolderMode,
    pub folder_date: FolderDate,
    pub change_date_of_items: bool,
    pub trash_archive: bool,
    pub reveal_item: bool,
    /// `None` bedeutet automatische Erkennung.
    pub filename_encoding: Option<u32>,
    pub detection_threshold: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            destination_mode: DestinationMode::SameFolder,
            destination_path: placement::desktop_dir(),
            last_destination: None,
            folder_mode: FolderMode::OnlyIfMultiple,
            folder_date: FolderDate::Current,
            change_date_of_items: false,
            trash_archive: false,
            reveal_item: true,
            filename_encoding: None,
            detection_threshold: 80,
        }
    }
}

fn settings_file() -> PathBuf {
    placement::home_dir().join("Library/Application Support/Unpackr/settings.txt")
}

fn path_text(path: &Option<PathBuf>) -> String {
    path.as_ref().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Settings {
    /// Lädt die gespeicherten Einstellungen. Fehlt die Datei, gelten die Standardwerte.
    pub fn load() -> Settings {
        let mut settings = Settings::default();
        let text = std::fs::read_to_string(settings_file()).unwrap_or_default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            settings.apply(key, value);
        }
        settings
    }

    /// Übernimmt eine Zeile der Datei. Unbekannte Schlüssel und unlesbare Werte lassen den Standard stehen.
    fn apply(&mut self, key: &str, value: &str) {
        let flag = value == "1";
        match key {
            "destination_mode" => {
                self.destination_mode = match value {
                    "2" => DestinationMode::FixedFolder,
                    "3" => DestinationMode::AskEveryTime,
                    _ => DestinationMode::SameFolder,
                }
            }
            "destination_path" if !value.is_empty() => self.destination_path = PathBuf::from(value),
            "last_destination" if !value.is_empty() => self.last_destination = Some(PathBuf::from(value)),
            "folder_mode" => {
                self.folder_mode = match value {
                    "2" => FolderMode::Always,
                    "3" => FolderMode::Never,
                    _ => FolderMode::OnlyIfMultiple,
                }
            }
            "folder_date" => self.folder_date = if value == "2" { FolderDate::Archive } else { FolderDate::Current },
            "change_date_of_items" => self.change_date_of_items = flag,
            "trash_archive" => self.trash_archive = flag,
            "reveal_item" => self.reveal_item = flag,
            "filename_encoding" => self.filename_encoding = value.parse().ok(),
            "detection_threshold" => self.detection_threshold = value.parse().unwrap_or(self.detection_threshold),
            _ => {}
        }
    }

    fn to_text(&self) -> String {
        let encoding = self.filename_encoding.map(|id| id.to_string()).unwrap_or_default();
        format!(
            "destination_mode={}\ndestination_path={}\nlast_destination={}\nfolder_mode={}\nfolder_date={}\n\
             change_date_of_items={}\ntrash_archive={}\nreveal_item={}\nfilename_encoding={}\ndetection_threshold={}\n",
            self.destination_mode as u8,
            self.destination_path.display(),
            path_text(&self.last_destination),
            self.folder_mode as u8,
            self.folder_date as u8,
            self.change_date_of_items as u8,
            self.trash_archive as u8,
            self.reveal_item as u8,
            encoding,
            self.detection_threshold,
        )
    }

    /// Speichert die Einstellungen. Ein Fehler landet auf der Konsole, das Programm läuft weiter.
    pub fn save(&self) {
        let path = settings_file();
        let written = path
            .parent()
            .map(std::fs::create_dir_all)
            .transpose()
            .and_then(|_| std::fs::write(&path, self.to_text()));
        if let Err(error) = written {
            eprintln!("Could not save settings to {}: {error}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let original = Settings {
            destination_mode: DestinationMode::AskEveryTime,
            folder_mode: FolderMode::Never,
            folder_date: FolderDate::Archive,
            trash_archive: true,
            reveal_item: false,
            filename_encoding: Some(0x0500),
            detection_threshold: 55,
            last_destination: Some(PathBuf::from("/tmp/ziel ordner")),
            ..Settings::default()
        };
        let mut loaded = Settings::default();
        for (key, value) in original.to_text().lines().filter_map(|line| line.split_once('=')) {
            loaded.apply(key, value);
        }
        assert_eq!(loaded, original);
    }
}
