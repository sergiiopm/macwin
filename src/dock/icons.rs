//! High resolution icons taken from Windows itself (the same ones that Explorer
//! uses), turned into bitmaps ready for Direct2D.

use std::collections::HashMap;
use std::time::SystemTime;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{DeleteObject, HPALETTE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICFormatConverter,
    IWICImagingFactory, WICBitmapCacheOnLoad, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
    WICBitmapUseAlpha,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, GIL_PERINSTANCE, IExtractIconW, IShellItem, IShellItemImageFactory,
    PathIsNetworkPathW, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};
use windows::core::{HSTRING, PCWSTR, Result};

/// Date and size of a file, to know whether it is still the same one.
type Stamp = (SystemTime, u64);

struct Cached {
    icon: Option<IWICBitmap>,
    /// How its files were just before reading it.
    stamps: Vec<Option<Stamp>>,
}

pub struct IconLoader {
    wic: IWICImagingFactory,
    cache: HashMap<String, Cached>,
}

/// How the files of an icon are now. `None` for what is not there or is not a file (a Store
/// app), and for the network, which could leave the dock waiting.
fn stamps(sources: &[String]) -> Vec<Option<Stamp>> {
    let stamp = |source: &String| {
        if unsafe { PathIsNetworkPathW(&HSTRING::from(source)) }.as_bool() {
            return None;
        }
        let file = std::fs::metadata(source).ok()?;
        Some((file.modified().ok()?, file.len()))
    };
    sources.iter().map(stamp).collect()
}

impl IconLoader {
    pub fn new() -> Result<Self> {
        let wic = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
        Ok(Self { wic, cache: HashMap::new() })
    }

    /// The icon of the first source that works (cached).
    pub fn get(&mut self, key: &str, sources: &[String], size: i32) -> Option<IWICBitmap> {
        if let Some(cached) = self.cache.get(key) {
            return cached.icon.clone();
        }
        let stamps = stamps(sources);
        let icon = sources.iter().find_map(|s| self.load(s, size));
        self.cache.insert(key.to_string(), Cached { icon: icon.clone(), stamps });
        icon
    }

    /// Reads a cached icon again if its files have changed, which is what happens when an app
    /// is updated. Says whether there is another one to draw.
    ///
    /// A file that is missing or cannot be read is halfway through being replaced. The icon
    /// that there was stays, and the next time it tries again.
    pub fn renew(&mut self, key: &str, sources: &[String], size: i32) -> bool {
        let Some(cached) = self.cache.get(key) else {
            return false;
        };
        let stamps = stamps(sources);
        if !stamps.iter().zip(&cached.stamps).any(|(now, then)| now.is_some() && now != then) {
            return false;
        }
        let Some(icon) = sources.iter().find_map(|s| self.read_file(s, size)) else {
            return false;
        };
        self.cache.insert(key.to_string(), Cached { icon: Some(icon), stamps });
        true
    }

    fn load(&self, source: &str, size: i32) -> Option<IWICBitmap> {
        // For a Store app, "only the icon" is a tiny one on a plate of the accent colour.
        // Without asking for that, it is the clean one.
        if source.starts_with("shell:AppsFolder") {
            return self.ask_shell(source, size, SIIGBF_BIGGERSIZEOK);
        }
        self.read_file(source, size)
            .or_else(|| self.ask_shell(source, size, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK))
    }

    /// The icon that a program, a shortcut or an .ico has at this moment.
    ///
    /// `ask_shell` is no good for one that may change. Windows remembers the first icon that
    /// it read from each path and keeps giving it to this process, whatever is in the file now.
    fn read_file(&self, source: &str, size: i32) -> Option<IWICBitmap> {
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(source), None).ok()?;
            let file: IExtractIconW = item.BindToHandler(None, &BHID_SFUIObject).ok()?;
            let mut place = [0u16; 1024];
            let (mut index, mut flags) = (0, 0);
            file.GetIconLocation(0, &mut place, &mut index, &mut flags).ok()?;
            // The icon of a document is the one of its type, and it is not in the file.
            if flags & GIL_PERINSTANCE == 0 {
                return None;
            }
            // If it only brings small images, there is nothing at that size. As Windows does,
            // the one of 48 goes in the middle then, without enlarging it.
            [size, 48].into_iter().find_map(|side| {
                let mut icon = HICON::default();
                file.Extract(PCWSTR(place.as_ptr()), index as u32, Some(&mut icon), None, side as u32).ok()?;
                if icon.is_invalid() {
                    return None;
                }
                let bitmap = self.wic.CreateBitmapFromHICON(icon);
                let _ = DestroyIcon(icon);
                self.centered(&bitmap.ok()?, size as u32).ok()
            })
        }
    }

    fn ask_shell(&self, source: &str, size: i32, flags: SIIGBF) -> Option<IWICBitmap> {
        unsafe {
            let factory: IShellItemImageFactory =
                SHCreateItemFromParsingName(&HSTRING::from(source), None).ok()?;
            let hbitmap = factory.GetImage(SIZE { cx: size, cy: size }, flags).ok()?;
            let bitmap =
                self.wic.CreateBitmapFromHBITMAP(hbitmap, HPALETTE::default(), WICBitmapUseAlpha);
            let _ = DeleteObject(hbitmap.into());
            let converter = self.premultiplied(&bitmap.ok()?).ok()?;
            self.wic.CreateBitmapFromSource(&converter, WICBitmapCacheOnLoad).ok()
        }
    }

    /// A square of `size` with the icon in the middle.
    fn centered(&self, icon: &IWICBitmap, size: u32) -> Result<IWICBitmap> {
        unsafe {
            let (mut w, mut h) = (0, 0);
            icon.GetSize(&mut w, &mut h)?;
            let stride = size * 4;
            let start = size.saturating_sub(h) / 2 * stride + size.saturating_sub(w) / 2 * 4;
            let mut pixels = vec![0u8; (stride * size) as usize];
            self.premultiplied(icon)?.CopyPixels(std::ptr::null(), stride, &mut pixels[start as usize..])?;
            self.wic.CreateBitmapFromMemory(size, size, &GUID_WICPixelFormat32bppPBGRA, stride, &pixels)
        }
    }

    /// Direct2D needs premultiplied alpha.
    fn premultiplied(&self, bitmap: &IWICBitmap) -> Result<IWICFormatConverter> {
        unsafe {
            let converter = self.wic.CreateFormatConverter()?;
            converter.Initialize(
                bitmap,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            Ok(converter)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use windows::Win32::Graphics::Imaging::WICRect;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IPersistFile};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::Interface;

    // Blue, green, red and alpha.
    const RED: [u8; 4] = [0, 0, 255, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];
    const NOTHING: [u8; 4] = [0; 4];

    /// An .ico of one colour, with an image of each side.
    fn ico(colour: [u8; 4], sides: &[u32]) -> Vec<u8> {
        let mut head: Vec<u8> = [0u16, 1, sides.len() as u16].iter().flat_map(|n| n.to_le_bytes()).collect();
        let mut images = Vec::new();
        for &side in sides {
            let offset = 6 + 16 * sides.len() + images.len();
            // The height counts double, because after the colours comes the mask.
            for n in [40, side, side * 2, 32 << 16 | 1, 0, 0, 0, 0, 0, 0] {
                images.extend(u32::to_le_bytes(n));
            }
            images.extend(colour.repeat((side * side) as usize));
            images.extend(vec![0; (side.div_ceil(32) * 4 * side) as usize]);
            let bytes = 6 + 16 * sides.len() + images.len() - offset;
            // 256 is written as 0.
            head.extend([side as u8, side as u8, 0, 0, 1, 0, 32, 0]);
            head.extend((bytes as u32).to_le_bytes());
            head.extend((offset as u32).to_le_bytes());
        }
        head.extend(images);
        head
    }

    fn shortcut(at: &Path, target: &Path) {
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(target)).unwrap();
            link.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(at), true).unwrap();
        }
    }

    fn start(folder: &str) -> (IconLoader, PathBuf) {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let dir = std::env::temp_dir().join(format!("macwin-{folder}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        (IconLoader::new().unwrap(), dir)
    }

    fn sources(paths: &[&Path]) -> Vec<String> {
        paths.iter().map(|p| p.to_string_lossy().into_owned()).collect()
    }

    fn pixel(icon: Option<IWICBitmap>, x: i32, y: i32) -> [u8; 4] {
        let mut px = [9; 4];
        unsafe { icon.unwrap().CopyPixels(&WICRect { X: x, Y: y, Width: 1, Height: 1 }, 4, &mut px).unwrap() };
        px
    }

    #[test]
    fn an_updated_app_gets_its_new_icon() {
        let (mut icons, dir) = start("updated");
        let (app, link) = (dir.join("app.ico"), dir.join("app.lnk"));
        std::fs::write(&app, ico(RED, &[256])).unwrap();
        shortcut(&link, &app);
        // On its own, and pinned with a shortcut that does not change.
        let all = [("app", sources(&[&app])), ("link", sources(&[&link, &app]))];
        for (key, sources) in &all {
            assert_eq!(pixel(icons.get(key, sources, 76), 38, 38), RED, "{key}");
            assert!(!icons.renew(key, sources, 76), "{key} has not changed yet");
        }
        std::fs::write(&app, ico(BLUE, &[256, 32])).unwrap();
        for (key, sources) in &all {
            assert_eq!(pixel(icons.get(key, sources, 76), 38, 38), RED, "{key} waits to be renewed");
            assert!(icons.renew(key, sources, 76), "{key} has changed");
            assert_eq!(pixel(icons.get(key, sources, 76), 38, 38), BLUE, "{key}");
            assert!(!icons.renew(key, sources, 76), "{key} is up to date");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_icon_stays_while_the_file_is_being_replaced() {
        let (mut icons, dir) = start("replaced");
        let app = dir.join("app.ico");
        let sources = sources(&[&app]);
        std::fs::write(&app, ico(RED, &[256])).unwrap();
        assert_eq!(pixel(icons.get("app", &sources, 76), 38, 38), RED);

        std::fs::remove_file(&app).unwrap();
        assert!(!icons.renew("app", &sources, 76), "it is gone");
        let new = ico(BLUE, &[256, 32]);
        std::fs::write(&app, &new[..new.len() / 2]).unwrap();
        assert!(!icons.renew("app", &sources, 76), "it is half written");
        std::fs::write(&app, &new).unwrap();
        let locked = std::fs::OpenOptions::new().write(true).share_mode(0).open(&app).unwrap();
        assert!(!icons.renew("app", &sources, 76), "it is locked");
        assert_eq!(pixel(icons.get("app", &sources, 76), 38, 38), RED);

        drop(locked);
        assert!(icons.renew("app", &sources, 76));
        assert_eq!(pixel(icons.get("app", &sources, 76), 38, 38), BLUE);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_small_icon_goes_in_the_middle() {
        let (mut icons, dir) = start("small");
        let app = dir.join("app.ico");
        std::fs::write(&app, ico(RED, &[32, 48])).unwrap();
        let icon = icons.get("app", &sources(&[&app]), 76);
        // 14 px at each side of the 48.
        for (x, y, colour) in [(38, 38, RED), (14, 61, RED), (13, 38, NOTHING), (62, 38, NOTHING), (38, 13, NOTHING)] {
            assert_eq!(pixel(icon.clone(), x, y), colour, "at {x}, {y}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
