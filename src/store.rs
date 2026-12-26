//! A small, single-user store. Lock compare-and-replace, and leave unreadable files alone.
use crate::model::Book;
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub fn folder() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("KNOWLEDGE_STUDIO_DIR").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = PathBuf::from(env::var_os("HOME")?);
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
    };
    Some(base.join("Knowledge Studio"))
}

pub fn read(dir: &Path) -> Result<Option<Book>, String> {
    let bytes = match fs::read(dir.join("book.json")) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("자료를 읽을 수 없습니다. {e}")),
    };
    let book: Book = serde_json::from_slice(&bytes)
        .map_err(|_| "자료 형식에 문제가 있습니다. 기존 파일을 보존했습니다.")?;
    book.check()?;
    Ok(Some(book))
}

fn save_error(e: io::Error) -> String {
    format!("저장하지 못했습니다. {e}")
}

pub fn record(dir: &Path, previous: &Book, has_file: bool, next: &Book) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(save_error)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("book.lock"))
        .map_err(save_error)?;
    lock.try_lock()
        .map_err(|_| "다른 창에서 저장 중입니다. 잠시 뒤 다시 시도하세요.")?;
    if read(dir)?.as_ref() != has_file.then_some(previous) {
        return Err("저장된 판이 달라졌습니다. 변경안을 복사한 뒤 다시 열어 주세요.".into());
    }
    let data = serde_json::to_vec_pretty(next).map_err(|_| "자료를 변환할 수 없습니다.")?;
    let tmp = dir.join(format!(
        ".book-{}-{}.tmp",
        std::process::id(),
        next.version()
    ));
    let mut f = File::create_new(&tmp).map_err(save_error)?;
    let result = (|| {
        f.write_all(&data)?;
        f.sync_all()?;
        fs::rename(&tmp, dir.join("book.json"))
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result.map_err(save_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reload_concurrent_edits_and_corruption() {
        let dir = env::temp_dir().join(format!(
            "ks-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let start = Book::default();
        let mut changed = start.current().clone();
        changed.partial = true;
        let new = start.append(changed, "허용".into()).unwrap();
        record(&dir, &start, false, &new).unwrap();
        assert!(record(&dir, &start, false, &new).is_err());
        assert_eq!(read(&dir).unwrap().unwrap(), new);
        let restored = new.append(start.current().clone(), "복원".into()).unwrap();
        record(&dir, &new, true, &restored).unwrap();
        assert!(record(&dir, &new, true, &restored).is_err());
        assert_eq!(read(&dir).unwrap().unwrap(), restored);
        fs::write(dir.join("book.json"), b"{bad input").unwrap();
        assert!(read(&dir).is_err());
        assert!(record(&dir, &start, false, &new).is_err());
        assert_eq!(fs::read(dir.join("book.json")).unwrap(), b"{bad input");
        fs::remove_dir_all(&dir).unwrap();
    }
}
