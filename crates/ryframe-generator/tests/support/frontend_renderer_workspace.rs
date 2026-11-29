use std::{fs, path::Path};

pub(super) fn copy_renderer_workspace(source: &Path, target: &Path) {
    fs::copy(source.join("package.json"), target.join("package.json")).unwrap();
    copy_renderer(
        &source.join("scripts/resource-render"),
        &target.join("scripts/resource-render"),
    );
}

fn copy_renderer(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        assert!(!kind.is_symlink());
        let destination = target.join(entry.file_name());
        if kind.is_dir() {
            copy_renderer(&entry.path(), &destination);
        } else {
            assert!(kind.is_file());
            fs::copy(entry.path(), destination).unwrap();
        }
    }
}
