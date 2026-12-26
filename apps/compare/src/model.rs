use std::path::{Path, PathBuf};

use jettyterm_compare_core::{
    folder::{FolderComparison, FolderScanOptions, compare_folders},
    hex::HexComparison,
    text::{Comparison, MAX_TEXT_BYTES},
};
use jettyterm_compare_engine::local;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Text,
    Folder,
    Hex,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Text, Self::Folder, Self::Hex];

    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Folder => "Folders",
            Self::Hex => "Hexadecimal",
        }
    }
}

pub enum ResultView {
    Text(Comparison),
    Folder(FolderComparison),
    Hex(HexComparison),
}

#[derive(Clone)]
pub struct Request {
    pub mode: Mode,
    pub paths: [PathBuf; 2],
    pub ignore: String,
    // Folder rows are opened against the scanned roots. Recheck the path
    // components because the on-disk tree may have changed after the scan.
    pub relative: Option<String>,
}

impl Request {
    fn inputs(&self) -> Result<[PathBuf; 2], String> {
        let Some(relative) = &self.relative else {
            return Ok(self.paths.clone());
        };
        Ok([
            read(&self.paths[0], |root| local::verified_child(root, relative))?,
            read(&self.paths[1], |root| local::verified_child(root, relative))?,
        ])
    }

    pub fn labels(&self) -> [PathBuf; 2] {
        self.paths.clone().map(|path| match &self.relative {
            Some(relative) => path.join(relative),
            None => path,
        })
    }

    pub fn load(&self) -> Result<ResultView, String> {
        let [left, right] = self.inputs()?;
        match self.mode {
            Mode::Text => {
                let text = |path: &Path| {
                    local::text(path).map_err(|err| format!("{} — {err}", path.display()))
                };
                Comparison::try_new(text(&left)?, text(&right)?)
                    .map(ResultView::Text)
                    .map_err(|err| err.to_string())
            }
            Mode::Folder => {
                let options = FolderScanOptions::new(&self.ignore)?;
                let left = read(&left, |path| local::folder(path, options.clone()))?;
                let right = read(&right, |path| local::folder(path, options))?;
                Ok(ResultView::Folder(compare_folders(left, right)))
            }
            Mode::Hex => {
                let bytes = |path: &Path| read(path, |path| local::bytes(path, MAX_TEXT_BYTES));
                Ok(ResultView::Hex(HexComparison::new([
                    bytes(&left)?,
                    bytes(&right)?,
                ])))
            }
        }
    }
}

fn read<T>(path: &Path, load: impl FnOnce(&Path) -> std::io::Result<T>) -> Result<T, String> {
    load(path).map_err(|err| format!("{} — {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn folder_drill_down_and_hex_compare_leave_inputs_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let canonical = dir.path().canonicalize().unwrap();
        let roots = [canonical.join("left"), canonical.join("right")];
        for (root, content) in roots.iter().zip([b"left\n", b"rght\n"]) {
            fs::create_dir_all(root.join("nested")).unwrap();
            fs::write(root.join("nested/test.txt"), content).unwrap();
            fs::write(root.join("ignore.log"), root.as_os_str().as_encoded_bytes()).unwrap();
        }
        let mut request = Request {
            mode: Mode::Folder,
            paths: roots.clone(),
            ignore: "*.log".into(),
            relative: None,
        };
        let ResultView::Folder(folder) = request.load().unwrap() else {
            panic!()
        };
        assert!(!folder.incomplete);
        assert_eq!(folder.rows.len(), 1);
        assert!(folder.rows[0].regular_file_pair);
        request.relative = Some(folder.rows[0].path.clone());
        request.mode = Mode::Text;
        let ResultView::Text(text) = request.load().unwrap() else {
            panic!()
        };
        assert_eq!(text.changes().len(), 1);
        request.mode = Mode::Hex;
        let ResultView::Hex(hex) = request.load().unwrap() else {
            panic!()
        };
        assert_eq!(hex.difference(0), Some(0..3));
        assert_eq!(
            fs::read(roots[0].join("nested/test.txt")).unwrap(),
            b"left\n"
        );
        assert_eq!(
            fs::read(roots[1].join("nested/test.txt")).unwrap(),
            b"rght\n"
        );
        request.relative = Some("../nested/test.txt".into());
        assert!(request.load().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn drill_down_refuses_parent_replaced_by_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let left = root.join("left");
        fs::create_dir(&left).unwrap();
        std::os::unix::fs::symlink(&root, left.join("nested")).unwrap();
        let request = Request {
            mode: Mode::Text,
            paths: [left, root],
            ignore: String::new(),
            relative: Some("nested/file".into()),
        };
        let Err(error) = request.load() else {
            panic!("unsafe path was opened");
        };
        assert!(error.contains("symbolic links"), "{error}");
    }
}
