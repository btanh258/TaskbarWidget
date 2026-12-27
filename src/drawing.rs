//! Native drawing shared by the taskbar and flyout. Fonts, layouts and decoded
//! icon resources belong to the UI thread and survive individual paint calls.
use std::{
    cell::RefCell,
    collections::HashMap,
    ptr::{null, null_mut},
};
use windows::{
    Win32::{
        Graphics::{Gdi::HDC, GdiPlus::*},
        System::Com::IStream,
        UI::Shell::SHCreateMemStream,
    },
    core::{HSTRING, PCWSTR},
};
pub const LEFT: StringAlignment = StringAlignmentNear;
pub const CENTER: StringAlignment = StringAlignmentCenter;
pub const RIGHT: StringAlignment = StringAlignmentFar;
pub const NORMAL: &str = "Segoe UI";
pub const BOLD: &str = "Segoe UI Semibold";
pub const SEGOE_UI_BOLD: &str = "Segoe UI Bold";
pub const GLYPH: &str = "Segoe Fluent Icons";
pub type Bounds = [f32; 4];

struct Asset {
    image: *mut GpImage,
    _stream: IStream,
    width: i32,
    height: i32,
}
impl Asset {
    fn load(bytes: &[u8]) -> Option<Self> {
        unsafe {
            let stream = SHCreateMemStream(Some(bytes))?;
            let mut image = null_mut();
            if GdipLoadImageFromStream(&stream, &mut image).0 != 0 {
                return None;
            }
            let (mut w, mut h) = (0, 0);
            GdipGetImageWidth(image, &mut w);
            GdipGetImageHeight(image, &mut h);
            let asset = Self {
                image,
                _stream: stream,
                width: w as _,
                height: h as _,
            };
            (w > 0 && h > 0).then_some(asset)
        }
    }
}
impl Drop for Asset {
    fn drop(&mut self) {
        unsafe {
            GdipDisposeImage(self.image);
        }
    }
}
struct Resources {
    token: usize,
    fonts: HashMap<(&'static str, i32), *mut GpFont>,
    icons: HashMap<&'static str, Option<Asset>>,
    brush: *mut GpSolidFill,
    format: *mut GpStringFormat,
    tint: *mut GpImageAttributes,
    strip_format: *mut GpStringFormat,
}
impl Resources {
    fn new() -> Self {
        unsafe {
            let mut token = 0;
            let status = GdiplusStartup(
                &mut token,
                &GdiplusStartupInput {
                    GdiplusVersion: 1,
                    ..Default::default()
                },
                null_mut(),
            );
            assert_eq!(status.0, 0, "GDI+ startup");
            let (mut brush, mut format, mut tint) = (null_mut(), null_mut(), null_mut());
            GdipCreateSolidFill(0xffffffff, &mut brush);
            GdipCreateStringFormat(StringFormatFlagsNoWrap.0, 0, &mut format);
            GdipSetStringFormatLineAlign(format, CENTER);
            GdipSetStringFormatTrimming(format, StringTrimmingEllipsisCharacter);
            GdipCreateImageAttributes(&mut tint);
            let mut strip_format = null_mut();
            GdipStringFormatGetGenericTypographic(&mut strip_format);
            let mut flags = 0;
            GdipGetStringFormatFlags(strip_format, &mut flags);
            GdipSetStringFormatFlags(
                strip_format,
                flags | StringFormatFlagsMeasureTrailingSpaces.0 | StringFormatFlagsNoWrap.0,
            );
            GdipSetStringFormatLineAlign(strip_format, CENTER);
            Self {
                token,
                brush,
                format,
                tint,
                strip_format,
                fonts: HashMap::new(),
                icons: HashMap::new(),
            }
        }
    }
    fn font(&mut self, face: &'static str, size: i32) -> *mut GpFont {
        *self.fonts.entry((face, size)).or_insert_with(|| unsafe {
            let (family_name, style) = if face == SEGOE_UI_BOLD {
                (NORMAL, FontStyleBold.0)
            } else {
                (face, FontStyleRegular.0)
            };
            let mut family = null_mut();
            if GdipCreateFontFamilyFromName(&HSTRING::from(family_name), null_mut(), &mut family).0
                != 0
            {
                if face != GLYPH
                    || GdipCreateFontFamilyFromName(
                        &HSTRING::from("Segoe MDL2 Assets"),
                        null_mut(),
                        &mut family,
                    )
                    .0 != 0
                {
                    GdipGetGenericFontFamilySansSerif(&mut family);
                }
            }
            let mut f = null_mut();
            GdipCreateFont(family, size as f32, style, UnitPixel, &mut f);
            GdipDeleteFontFamily(family);
            f
        })
    }
}
impl Drop for Resources {
    fn drop(&mut self) {
        unsafe {
            self.icons.clear();
            for f in self.fonts.values() {
                GdipDeleteFont(*f);
            }
            GdipDeleteBrush(self.brush.cast());
            GdipDeleteStringFormat(self.format);
            GdipDeleteStringFormat(self.strip_format);
            GdipDisposeImageAttributes(self.tint);
            GdiplusShutdown(self.token);
        }
    }
}
thread_local! {static RES: RefCell<Resources> = RefCell::new(Resources::new());}

pub struct Canvas(*mut GpGraphics, bool);
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.0);
        }
    }
}
impl Canvas {
    pub fn from_dc(dc: HDC, scale: f32) -> Option<Self> {
        RES.with(|_| {});
        let mut g = null_mut();
        (unsafe { GdipCreateFromHDC(dc, &mut g) }.0 == 0).then(|| Self::setup(g, scale, true))
    }
    pub fn for_measurement(dc: HDC) -> Option<Self> {
        let mut c = Self::from_dc(dc, 1.)?;
        c.1 = true;
        Some(c)
    }
    pub fn bitmap(width: i32, height: i32, bits: *mut u8, draw: impl FnOnce(&Self)) -> bool {
        unsafe {
            RES.with(|_| {});
            let mut bmp = null_mut();
            // PixelFormat32bppPARGB, top-down premultiplied BGRA shared with the DIB.
            if GdipCreateBitmapFromScan0(width, height, width * 4, 0x000e200b, Some(bits), &mut bmp)
                .0
                != 0
            {
                return false;
            }
            let mut g = null_mut();
            let ok = GdipGetImageGraphicsContext(bmp.cast(), &mut g).0 == 0;
            if ok {
                let canvas = Self::setup(g, 1., false);
                draw(&canvas);
            }
            GdipDisposeImage(bmp.cast());
            ok
        }
    }
    fn setup(g: *mut GpGraphics, scale: f32, opaque: bool) -> Self {
        unsafe {
            GdipSetPageUnit(g, UnitPixel);
            GdipScaleWorldTransform(g, scale, scale, MatrixOrderAppend);
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
            GdipSetTextRenderingHint(
                g,
                if opaque {
                    TextRenderingHintClearTypeGridFit
                } else {
                    TextRenderingHintAntiAliasGridFit
                },
            );
            Self(g, !opaque)
        }
    }
    pub fn grayscale_text(&self) {
        unsafe {
            GdipSetTextRenderingHint(self.0, TextRenderingHintAntiAliasGridFit);
        }
    }
    pub fn clear(&self, argb: u32) {
        unsafe {
            GdipGraphicsClear(self.0, argb);
        }
    }
    pub fn clip(&self, [x, y, w, h]: Bounds) {
        unsafe {
            GdipSetClipRect(self.0, x, y, w, h, CombineModeReplace);
        }
    }
    pub fn fill(&self, [x, y, w, h]: Bounds, rad: f32, rgb: u32) {
        RES.with_borrow(|r| unsafe {
            GdipSetSolidFillColor(r.brush, 0xff000000 | rgb);
            let d = (2. * rad).min(w).min(h);
            if d <= 1. {
                GdipFillRectangle(self.0, r.brush.cast(), x, y, w, h);
                return;
            }
            let mut p = null_mut();
            GdipCreatePath(FillModeAlternate, &mut p);
            for (ax, ay, a) in [
                (x, y, 180.),
                (x + w - d, y, 270.),
                (x + w - d, y + h - d, 0.),
                (x, y + h - d, 90.),
            ] {
                GdipAddPathArc(p, ax, ay, d, d, a, 90.);
            }
            GdipClosePathFigure(p);
            GdipFillPath(self.0, r.brush.cast(), p);
            GdipDeletePath(p);
        })
    }
    pub fn text(
        &self,
        text: &str,
        face: &'static str,
        size: i32,
        rgb: u32,
        [x, y, w, h]: Bounds,
        align: StringAlignment,
    ) {
        let s = HSTRING::from(text);
        RES.with_borrow_mut(|r| unsafe {
            let format = if self.1 { r.strip_format } else { r.format };
            let f = r.font(face, size);
            GdipSetSolidFillColor(r.brush, 0xff000000 | rgb);
            GdipSetStringFormatAlign(format, align);
            GdipDrawString(
                self.0,
                PCWSTR(s.as_ptr()),
                s.len() as _,
                f,
                &RectF {
                    X: x,
                    Y: y,
                    Width: w,
                    Height: h,
                },
                format,
                r.brush.cast(),
            );
        });
    }
    pub fn measure(&self, text: &str, face: &'static str, size: i32) -> f32 {
        if text.is_empty() {
            return 0.;
        }
        let s = HSTRING::from(text);
        RES.with_borrow_mut(|r| unsafe {
            let format = if self.1 { r.strip_format } else { r.format };
            let f = r.font(face, size);
            let mut bounds = RectF::default();
            GdipSetStringFormatAlign(format, LEFT);
            GdipMeasureString(
                self.0,
                PCWSTR(s.as_ptr()),
                s.len() as _,
                f,
                &RectF {
                    Width: 4096.,
                    Height: 256.,
                    ..Default::default()
                },
                format,
                &mut bounds,
                null_mut(),
                null_mut(),
            );
            bounds.Width
        })
    }
    pub fn icon(&self, kind: &str, rgb: u32, [x, y, w, h]: Bounds) {
        let drawn = RES.with_borrow_mut(|r| unsafe {
            let (name, bytes): (&'static str, &[u8]) = match kind {
                "headset" => ("headset", include_bytes!("../icons/headset.png")),
                "mouse" => ("mouse", include_bytes!("../icons/mouse.png")),
                "keyboard" => ("keyboard", include_bytes!("../icons/keyboard.png")),
                "controller" => ("controller", include_bytes!("../icons/controller.png")),
                "phone" | "cellphone" => ("phone", include_bytes!("../icons/phone.png")),
                "speaker" => ("speaker", include_bytes!("../icons/speaker.png")),
                _ => return false,
            };
            let Some(a) = r
                .icons
                .entry(name)
                .or_insert_with(|| Asset::load(bytes))
                .as_ref()
            else {
                return false;
            };
            let scale = (w / a.width as f32).min(h / a.height as f32);
            let (iw, ih) = (a.width as f32 * scale, a.height as f32 * scale);
            let mut m = ColorMatrix::default();
            m.m[20] = ((rgb >> 16) & 255) as f32 / 255.;
            m.m[21] = ((rgb >> 8) & 255) as f32 / 255.;
            m.m[22] = (rgb & 255) as f32 / 255.;
            m.m[18] = 1.;
            m.m[24] = 1.;
            GdipSetImageAttributesColorMatrix(
                r.tint,
                ColorAdjustTypeBitmap,
                true,
                &m,
                null(),
                ColorMatrixFlagsDefault,
            );
            GdipDrawImageRectRect(
                self.0,
                a.image,
                x + (w - iw) / 2.,
                y + (h - ih) / 2.,
                iw,
                ih,
                0.,
                0.,
                a.width as _,
                a.height as _,
                UnitPixel,
                r.tint,
                0,
                null_mut(),
            );
            true
        });
        if !drawn {
            self.text(
                "\u{e772}",
                GLYPH,
                (h * 0.74) as _,
                rgb,
                [x, y, w, h],
                CENTER,
            );
        }
    }
}
