//! Settings with their defaults and their storage as a text file
//! with one `key=value` line per setting.

use std::path::PathBuf;

use crate::placement;

/// Where files are extracted to. The numbers are the stored values and must not change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DestinationMode {
    SameFolder = 1,
    FixedFolder = 2,
    AskEveryTime = 3,
}

/// When a wrapping folder is created around the extracted items. The numbers are the stored values and must not change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FolderMode {
    OnlyIfMultiple = 1,
    Always = 2,
    Never = 3,
}

/// Which date the created folder gets. The numbers are the stored values and must not change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FolderDate {
    Current = 1,
    Archive = 2,
}

/// All settings of the program.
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
    /// `None` means automatic detection.
    pub filename_encoding: Option<u32>,
    /// Minimum detection confidence in percent; below it the user is asked.
    pub detection_threshold: u8,
}

impl Default for Settings {
    /// The factory defaults, also used for every key missing from the file.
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

/// Location of the settings file inside the user's Application Support folder.
fn settings_file() -> PathBuf {
    placement::home_dir().join("Library/Application Support/Unpackr/settings.txt")
}

/// Path as text for the file, empty if unset.
fn path_text(path: Option<&PathBuf>) -> String {
    path.map(|path| path.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Settings {
    /// Loads the saved settings. If the file is missing, the defaults apply.
    pub fn load() -> Settings {
        let mut settings = Settings::default();
        // A missing or unreadable file is normal on first launch, so it silently falls back to defaults.
        let text = std::fs::read_to_string(settings_file()).unwrap_or_default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            settings.apply(key, value);
        }
        settings
    }

    /// Applies one line of the file. Unknown keys and unreadable values leave the current value in place.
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
            "folder_date" => {
                self.folder_date = if value == "2" {
                    FolderDate::Archive
                } else {
                    FolderDate::Current
                }
            }
            "change_date_of_items" => self.change_date_of_items = flag,
            "trash_archive" => self.trash_archive = flag,
            "reveal_item" => self.reveal_item = flag,
            "filename_encoding" => self.filename_encoding = value.parse().ok(),
            "detection_threshold" => self.detection_threshold = value.parse().unwrap_or(self.detection_threshold),
            _ => {}
        }
    }

    /// Serializes all settings as `key=value` lines, the inverse of [`Settings::apply`].
    fn to_text(&self) -> String {
        let encoding = self.filename_encoding.map(|id| id.to_string()).unwrap_or_default();
        format!(
            "destination_mode={}\ndestination_path={}\nlast_destination={}\nfolder_mode={}\nfolder_date={}\n\
             change_date_of_items={}\ntrash_archive={}\nreveal_item={}\nfilename_encoding={}\ndetection_threshold={}\n",
            self.destination_mode as u8,
            self.destination_path.display(),
            path_text(self.last_destination.as_ref()),
            self.folder_mode as u8,
            self.folder_date as u8,
            u8::from(self.change_date_of_items),
            u8::from(self.trash_archive),
            u8::from(self.reveal_item),
            encoding,
            self.detection_threshold,
        )
    }

    /// Saves the settings. An error is printed to the console and the program keeps running.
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

    /// Pins that saving to text and loading it back yields identical settings.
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
