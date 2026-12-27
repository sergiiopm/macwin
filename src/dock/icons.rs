//! High resolution icons taken from Windows itself (the same ones that Explorer
//! uses), turned into bitmaps ready for Direct2D.

use std::collections::HashMap;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{DeleteObject, HPALETTE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory,
    WICBitmapCacheOnLoad, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICBitmapUseAlpha,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::core::{HSTRING, Result};

pub struct IconLoader {
    wic: IWICImagingFactory,
    cache: HashMap<String, Option<IWICBitmap>>,
}

impl IconLoader {
    pub fn new() -> Result<Self> {
        let wic = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
        Ok(Self { wic, cache: HashMap::new() })
    }

    /// The icon of the first source that works (cached).
    pub fn get(&mut self, key: &str, sources: &[String], size: i32) -> Option<IWICBitmap> {
        if let Some(cached) = self.cache.get(key) {
            return cached.clone();
        }
        let bitmap = sources.iter().find_map(|s| self.load(s, size));
        self.cache.insert(key.to_string(), bitmap.clone());
        bitmap
    }

    fn load(&self, source: &str, size: i32) -> Option<IWICBitmap> {
        unsafe {
            let factory: IShellItemImageFactory =
                SHCreateItemFromParsingName(&HSTRING::from(source), None).ok()?;
            // For a Store app, "only the icon" is a tiny one on a plate of the accent colour.
            // Without asking for that, it is the clean one.
            let flags = if source.starts_with("shell:AppsFolder") {
                SIIGBF_BIGGERSIZEOK
            } else {
                SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK
            };
            let hbitmap = factory.GetImage(SIZE { cx: size, cy: size }, flags).ok()?;
            let bitmap =
                self.wic.CreateBitmapFromHBITMAP(hbitmap, HPALETTE::default(), WICBitmapUseAlpha);
            let _ = DeleteObject(hbitmap.into());
            let bitmap = bitmap.ok()?;
            // Direct2D needs premultiplied alpha.
            let converter = self.wic.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &bitmap,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            self.wic.CreateBitmapFromSource(&converter, WICBitmapCacheOnLoad).ok()
        }
    }
}
