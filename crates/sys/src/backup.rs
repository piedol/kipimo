//! When Time Machine last finished a backup, from its preferences (readable with Full Disk
//! Access).

use std::time::{SystemTime, UNIX_EPOCH};

const PREFERENCES: &str = "/Library/Preferences/com.apple.TimeMachine.plist";

/// The latest backup on any destination (Unix seconds). `None` when Time Machine isn't backing
/// up by itself, has never finished a backup, or can't be read.
pub fn last_backup() -> Option<i64> {
    latest(&plist::Value::from_file(PREFERENCES).ok()?)
}

fn latest(prefs: &plist::Value) -> Option<i64> {
    let prefs = prefs.as_dictionary()?;
    if !prefs.get("AutoBackup")?.as_boolean()? {
        return None;
    }
    prefs
        .get("Destinations")?
        .as_array()?
        .iter()
        .filter_map(|d| d.as_dictionary()?.get("SnapshotDates")?.as_array())
        .flatten()
        .filter_map(|d| {
            SystemTime::from(d.as_date()?)
                .duration_since(UNIX_EPOCH)
                .ok()
        })
        .map(|d| d.as_secs() as i64)
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs(auto: bool, dates: &str) -> plist::Value {
        let xml = format!(
            r#"<plist version="1.0"><dict><key>AutoBackup</key><{auto}/>
<key>Destinations</key><array><dict><key>DestinationID</key><string>A</string></dict>
<dict><key>SnapshotDates</key><array>{dates}</array></dict></array></dict></plist>"#
        );
        plist::Value::from_reader_xml(xml.as_bytes()).unwrap()
    }

    #[test]
    fn newest_backup_of_a_mac_that_backs_up() {
        let dates = "<date>1970-01-03T00:00:00Z</date><date>1970-01-02T00:00:00Z</date>";
        assert_eq!(latest(&prefs(true, dates)), Some(2 * 86_400));
        assert_eq!(latest(&prefs(true, "")), None);
        assert_eq!(latest(&prefs(false, dates)), None, "switched off");
    }
}
