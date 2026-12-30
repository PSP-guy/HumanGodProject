//! Pictures that a mod sends in its chats and posts. The game keeps those of its own in files that only it can read.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockEncryptMut, KeyIvInit};
use anyhow::{Context, Result};
use xxhash_rust::xxh3::xxh3_128;

use super::{new_cab, Work, OWN};
use crate::catalog::{File, Place};
use crate::manifest::Files;
use crate::things::TEXT;
use crate::value::Value;

/// Where the game has them. The name of the picture comes after it, and then the ending.
const FOLDER: &str = "Assets/AssetBundleResource/UI_Texture/None_Atlas/UI_Content/Sns_Picture/";
pub(super) const SENT: &str = "ChattingImage/";
pub(super) const POSTED: &str = "PostingImage/";
const ENDING: &str = ".bytes";
/// The game never changed the password of the library that it writes them with.
const PASSWORD: &[u8] = b"password";
const ROUNDS: u32 = 100;

/// A picture for the catalog, with the file it is in.
pub(super) struct Photo {
    key: String,
    id: String,
    files: Vec<File>,
    like: Place,
}

/// As the library does it: the start value comes first, and the key is made with it. The same picture gives the same file.
fn lock(name: &str, plain: &[u8]) -> Vec<u8> {
    let start = xxh3_128(&[name.as_bytes(), plain].concat()).to_le_bytes();
    let key: [u8; 16] = pbkdf2::pbkdf2_hmac_array::<sha1::Sha1, 16>(PASSWORD, &start, ROUNDS);
    let secret = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &start.into()).encrypt_padded_vec_mut::<Pkcs7>(plain);
    [&start[..], &secret].concat()
}

/// The game reads only these two kinds.
fn readable(data: Vec<u8>) -> Result<Vec<u8>> {
    let format = image::guess_format(&data)?;
    if let image::ImageFormat::Png | image::ImageFormat::Jpeg = format {
        return Ok(data);
    }
    let mut png = Cursor::new(Vec::new());
    image::load_from_memory_with_format(&data, format)?.write_to(&mut png, image::ImageFormat::Png)?;
    Ok(png.into_inner())
}

impl Work<'_> {
    /// Makes sure that the picture is in this one of the two folders: the game has it, or the mod brings it.
    pub(super) fn photo(&mut self, part: &str, name: &str, files: &Files) -> Result<()> {
        if let Some(file) = files.assets.get(name) {
            return self.new_photo(part, name, file).with_context(|| format!("图片「{name}」不能用"));
        }
        let key = format!("{FOLDER}{part}{name}{ENDING}");
        let like = self.game.find(&key, "TextAsset");
        let dir = if self.format >= 2 { "assets" } else { "pictures" };
        let like =
            like.with_context(|| format!("没有图片「{name}」：{dir} 文件夹和游戏的聊天、帖子图片里都没有"))?;
        let catalog = &self.game.catalog;
        let files = catalog.files(like).iter().map(|f| self.writer.game_file(*f)).collect::<Result<_>>()?;
        self.photos.push(Photo { key, id: catalog.id(like), files, like });
        Ok(())
    }

    fn new_photo(&mut self, part: &str, name: &str, file: &Path) -> Result<()> {
        let folder = format!("{FOLDER}{part}");
        let catalog = &self.game.catalog;
        let mut all: Vec<&str> = catalog.keys().filter(|k| k.starts_with(&folder) && k.ends_with(ENDING)).collect();
        all.sort_unstable();
        let like = all.into_iter().find_map(|key| {
            let place = self.game.find(key, "TextAsset")?;
            let open = self.game.read(&catalog.own_file(place)?).ok()?;
            (catalog.files(place).len() == 1 && open.things.of(TEXT).len() == 1).then_some((place, open))
        });
        let (place, mut open) = like.context("找不到可以当模板的图片")?;
        let data = lock(name, &readable(fs::read(file)?)?);
        let text = open.things.of(TEXT)[0];
        open.things.change(text, |text| {
            text.field("m_Name")?.set_text(name);
            *text.field("m_Script")? = Value::Bytes(data);
            Ok(())
        })?;
        // The same picture can be in both.
        let own = format!("{part}{name}");
        let inside = format!("{OWN}{own}/");
        let names = open.cabs().into_iter().map(|c| (c.clone(), new_cab(&c, &own))).collect();
        open.detach(&names, &inside)?;
        let path = self.new_file();
        fs::write(&path, open.write()?)?;
        let files = vec![self.writer.own_file(&path, self.game.catalog.files(place)[0])?];
        let id = format!("{inside}{}", self.game.catalog.id(place));
        self.photos.push(Photo { key: format!("{folder}{name}{ENDING}"), id, files, like: place });
        Ok(())
    }

    /// Has the faces of new heroes loaded before the pictures. When a picture of a post arrives, the game waits for the
    /// face of who posted it. If a second picture arrives during that, it waits for the same file forever. The faces of
    /// the game are loaded from the start, so only new ones need this.
    pub(super) fn list_photos(&mut self) {
        for mut photo in std::mem::take(&mut self.photos) {
            photo.files.extend(&self.faces);
            self.writer.thing(&photo.key, photo.id, &photo.files, photo.like);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockDecryptMut;

    #[test]
    fn what_is_locked_can_be_opened() {
        let secret = lock("photo", b"a picture");
        let (start, rest) = secret.split_at(16);
        let key: [u8; 16] = pbkdf2::pbkdf2_hmac_array::<sha1::Sha1, 16>(PASSWORD, start, ROUNDS);
        let start: [u8; 16] = start.try_into().unwrap();
        let opened = cbc::Decryptor::<aes::Aes128>::new(&key.into(), &start.into());
        assert_eq!(opened.decrypt_padded_vec_mut::<Pkcs7>(rest).unwrap(), b"a picture");
        assert_eq!(secret, lock("photo", b"a picture"));
        assert_ne!(secret, lock("other", b"a picture"));
    }
}
