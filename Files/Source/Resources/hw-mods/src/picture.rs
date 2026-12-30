//! Puts the pictures of a mod into the things of the game.

use anyhow::{ensure, Context, Result};
use image::imageops::{resize, FilterType};
use image::{Rgba32FImage, RgbaImage};

use crate::things::{Things, SPRITE};
use crate::value::Value;

/// The engine cannot show more.
const MAX_SIDE: u32 = 8192;
const RGBA32: i64 = 4;

pub fn read(bytes: &[u8]) -> Result<RgbaImage> {
    let picture = image::load_from_memory(bytes).context("不是能用的图片")?.into_rgba8();
    ensure!(picture.width().max(picture.height()) <= MAX_SIDE, "图片太大，每边最多 {MAX_SIDE} 像素");
    ensure!(picture.width().min(picture.height()) > 0, "图片是空的");
    Ok(picture)
}

/// The same picture with more around it: it goes on as in a mirror. `size` says how much larger it gets.
pub fn wider(picture: &RgbaImage, size: f32) -> RgbaImage {
    let grown = |side: u32| ((side as f32 * size) as u32).clamp(side, side * 3);
    let (width, height) = (grown(picture.width()), grown(picture.height()));
    let at = |place: u32, all: u32, side: u32| {
        let before = (all - side) / 2;
        let place = place.abs_diff(before) - u32::from(place < before);
        if place < side {
            place
        } else {
            2 * side - 1 - place
        }
    };
    RgbaImage::from_fn(width, height, |x, y| {
        *picture.get_pixel(at(x, width, picture.width()), at(y, height, picture.height()))
    })
}

/// The picture and its smaller copies, from the bottom to the top. Returns how many there are.
fn levels(picture: &RgbaImage, with_smaller: bool) -> (i64, Vec<u8>) {
    let mut now = image::imageops::flip_vertical(picture);
    let (mut count, mut out) = (1, now.as_raw().clone());
    while with_smaller && now.width().max(now.height()) > 1 {
        let (width, height) = ((now.width() / 2).max(1), (now.height() / 2).max(1));
        now = smaller(&now, width, height);
        out.extend(now.as_raw());
        count += 1;
    }
    (count, out)
}

fn smaller(picture: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    if picture.width() == width * 2 && picture.height() == height * 2 {
        return RgbaImage::from_fn(width, height, |x, y| {
            let at = |dx, dy| picture.get_pixel(2 * x + dx, 2 * y + dy).0;
            let four = [at(0, 0), at(1, 0), at(0, 1), at(1, 1)];
            image::Rgba(std::array::from_fn(|c| ((four.iter().map(|p| p[c] as u16).sum::<u16>() + 2) / 4) as u8))
        });
    }
    scale(picture, width, height)
}

/// Transparent pixels have any colour, so they must not count.
pub fn scale(picture: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let mut solid = Rgba32FImage::from_fn(picture.width(), picture.height(), |x, y| {
        let [r, g, b, a] = picture.get_pixel(x, y).0.map(|v| v as f32 / 255.0);
        image::Rgba([r * a, g * a, b * a, a])
    });
    solid = resize(&solid, width, height, FilterType::Triangle);
    RgbaImage::from_fn(width, height, |x, y| {
        let [r, g, b, a] = solid.get_pixel(x, y).0;
        let colour = |v: f32| if a > 0.0 { v / a } else { 0.0 };
        image::Rgba([colour(r), colour(g), colour(b), a].map(|v| (v * 255.0 + 0.5) as u8))
    })
}

fn set_texture(texture: &mut Value, picture: &RgbaImage) -> Result<()> {
    let with_smaller = texture.field("m_MipCount")?.whole().unwrap_or(1) > 1;
    let (count, data) = levels(picture, with_smaller);
    let (width, height) = picture.dimensions();
    for (field, value) in [
        ("m_Width", width.into()),
        ("m_Height", height.into()),
        ("m_CompleteImageSize", data.len() as i64),
        ("m_MipsStripped", 0),
        ("m_TextureFormat", RGBA32),
        ("m_MipCount", count),
        ("m_StreamingMipmaps", 0),
    ] {
        texture.field(field)?.set_whole(value)?;
    }
    *texture.field("m_PlatformBlob")? = Value::Bytes(Vec::new());
    *texture.field("image data")? = Value::Bytes(data);
    let stream = texture.field("m_StreamData")?;
    stream.field("offset")?.set_whole(0)?;
    stream.field("size")?.set_whole(0)?;
    stream.field("path")?.set_text("");
    Ok(())
}

/// The game shows only a part of a picture, cut out along its outline. This makes it a rectangle of the whole picture.
fn set_sprite(sprite: &mut Value, width: u32, height: u32) -> Result<()> {
    let (w, h) = (width as f32, height as f32);
    let float = |v: Option<&Value>| match v {
        Some(Value::Number(b)) if b.len() == 4 => Some(f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        _ => None,
    };
    let old = float(sprite.get("m_Rect").and_then(|r| r.get("width")))
        .filter(|w| *w > 0.0)
        .context("a sprite without size")?;
    let units = float(sprite.get("m_PixelsToUnits")).filter(|u| *u > 0.0).unwrap_or(100.0) * w / old;
    let pivot = |axis| float(sprite.get("m_Pivot").and_then(|p| p.get(axis))).unwrap_or(0.5);
    let (px, py) = (pivot("x") * w, pivot("y") * h);

    fn set_all(value: &mut Value, all: &[(&str, f32)]) -> Result<()> {
        all.iter().try_for_each(|(name, v)| value.field(name)?.set_float(*v))
    }
    let whole = [("x", 0.0), ("y", 0.0), ("width", w), ("height", h)];
    set_all(sprite.field("m_Rect")?, &whole)?;
    sprite.field("m_PixelsToUnits")?.set_float(units)?;
    *sprite.field("m_PhysicsShape")? = Value::List(Vec::new());
    let drawing = sprite.field("m_RD")?;
    set_all(drawing.field("textureRect")?, &whole)?;
    set_all(drawing.field("textureRectOffset")?, &[("x", 0.0), ("y", 0.0)])?;
    set_all(drawing.field("uvTransform")?, &[("x", units), ("y", px), ("z", units), ("w", py)])?;
    drawing.field("downscaleMultiplier")?.set_float(1.0)?;

    let corners = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)];
    let vertices = drawing.field("m_VertexData")?;
    vertices.field("m_VertexCount")?.set_whole(4)?;
    let mut data = Vec::new();
    for (x, y) in corners {
        data.extend([(x - px) / units, (y - py) / units, 0.0].iter().flat_map(|v: &f32| v.to_le_bytes()));
    }
    // The places in the picture are a second list, if the sprite has one.
    let with_places = vertices
        .field("m_Channels")?
        .list()?
        .iter()
        .filter(|c| c.get("dimension").and_then(Value::whole).unwrap_or(0) > 0)
        .count()
        > 1;
    if with_places {
        data.resize(data.len().next_multiple_of(16), 0);
        for (x, y) in corners {
            data.extend([x / w, y / h].iter().flat_map(|v: &f32| v.to_le_bytes()));
        }
    }
    *vertices.field("m_DataSize")? = Value::Bytes(data);
    let indices: Vec<u8> = [0u16, 2, 1, 2, 3, 1].iter().flat_map(|i| i.to_le_bytes()).collect();
    *drawing.field("m_IndexBuffer")? = Value::Bytes(indices);
    let parts = drawing.field("m_SubMeshes")?.list()?;
    parts.truncate(1);
    let part = parts.first_mut().context("a sprite without shape")?;
    for (field, value) in
        [("firstByte", 0), ("indexCount", 6), ("baseVertex", 0), ("firstVertex", 0), ("vertexCount", 4)]
    {
        part.field(field)?.set_whole(value)?;
    }
    Ok(())
}

/// The texture a sprite shows if it has it for itself, and not a place in a large sheet.
fn own_texture(sprite: &Value) -> Option<i64> {
    let id = |v: &Value| Some((v.get("m_FileID")?.whole()?, v.get("m_PathID")?.whole()?));
    let is_in_sheet = id(sprite.get("m_SpriteAtlas")?)?.1 != 0;
    let (file, texture) = id(sprite.get("m_RD")?.get("texture")?)?;
    (file == 0 && !is_in_sheet).then_some(texture)
}

/// Gives a texture another picture. A sprite made of it shows the whole new picture.
pub fn replace(things: &mut Things, texture: i64, picture: &RgbaImage) -> Result<()> {
    let mut sprites = Vec::new();
    for id in things.of(SPRITE) {
        if own_texture(&things.get(id)?) == Some(texture) {
            sprites.push(id);
        }
    }
    let old = things.get(texture)?;
    let size = |name| old.get(name).and_then(Value::whole).unwrap_or(0) as u32;
    let old = (size("m_Width"), size("m_Height"));
    // The skin of a model fits in any size, and a single sprite is made to fit. Several of them need their places.
    let scaled = (sprites.len() > 1 && picture.dimensions() != old).then(|| scale(picture, old.0, old.1));
    let picture = scaled.as_ref().unwrap_or(picture);
    things.change(texture, |t| set_texture(t, picture))?;
    if let [sprite] = sprites[..] {
        things.change(sprite, |s| set_sprite(s, picture.width(), picture.height()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wider_picture_goes_on_as_in_a_mirror() {
        let picture = RgbaImage::from_fn(4, 2, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        let wide = wider(&picture, 2.0);
        let row: Vec<u8> = (0..8).map(|x| wide.get_pixel(x, 1)[0]).collect();
        assert_eq!((row, wide.dimensions()), (vec![1, 0, 0, 1, 2, 3, 3, 2], (8, 4)));
        assert_eq!((0..4).map(|y| wide.get_pixel(0, y)[1]).collect::<Vec<_>>(), [0, 0, 1, 1]);
        assert_eq!(wider(&picture, 0.5), picture);
    }
}
