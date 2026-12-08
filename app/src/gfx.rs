//! DirectComposition tree (proven in spike 0c), built on the decoder's D3D11
//! device so decoded NV12 frames never leave VRAM:
//!
//!   1. bezel: a tiny black bitmap stretched by the compositor and clipped to
//!      the phone's rounded outline, so a new size costs no drawing at all
//!   2. video: a composition swapchain clipped to the picture's rounded corners
//!   3. UI: the Slint overlay, premultiplied BGRA, in a virtual surface
//!
//! `set_layout` changes all three for a new window size; the caller commits
//! once, so the compositor shows every layer at the new size in one frame.

use std::sync::Arc;

use iphone_link_video::d3d11_context::{ComPtr, D3d11Nv12VramRing, LiveD3d11Gpu, Rect};
use iphone_link_video::nv12_hd_shader::HdNv12ShaderRenderer;
use windows::core::{Interface, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use crate::layout::{Layout, RRect};

/// Light sharpening the upstream renderer uses for CoreDevice HEVC downscales.
const SHARPEN: f32 = 0.28;

// Fields drop in order: everything made on the GPU (render target, shader,
// swapchain, compositor objects) goes before the GPU itself, which is last.
pub struct Gfx {
    ctx: ID3D11DeviceContext,
    dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    swapchain: IDXGISwapChain1,
    rtv: Option<ComPtr>,
    shader: HdNv12ShaderRenderer,
    bezel_clip: IDCompositionRectangleClip,
    bezel_fill: IDCompositionVisual,
    bezel_bitmap: IDCompositionSurface,
    bezel_scale: IDCompositionScaleTransform,
    video: IDCompositionVisual,
    video_clip: IDCompositionRectangleClip,
    ui_surface: IDCompositionVirtualSurface,
    sc_size: (u32, u32),
    /// Whether the swapchain shows a decoded frame (not the black picture).
    has_frame: bool,
    last_seq: u64,
    last_src: (u32, u32),
    /// Where the video sits inside the swapchain (physical px), for touch mapping.
    pub video_dst: Rect,
    pub presented: u32,
    /// Graphics card the decoder and compositor run on.
    pub adapter: String,
    /// The phone's real screen size: frames are cropped to it from the top
    /// left, which drops the black padding the stream adds.
    pub screen: Option<(u32, u32)>,
    /// Colour of the picture without video (black; a test colour in --bezel-test).
    pub empty: [f32; 4],
    ring: Arc<D3d11Nv12VramRing>,
    gpu: Arc<LiveD3d11Gpu>,
}

fn upload(ctx: &ID3D11DeviceContext, surface: &IDCompositionSurface, w: i32, h: i32, bgra: &[u8]) -> Result<()> {
    unsafe {
        let mut off = POINT::default();
        let tex: ID3D11Texture2D = surface.BeginDraw(None, &mut off)?;
        let b = D3D11_BOX { left: off.x as u32, top: off.y as u32, front: 0, right: (off.x + w) as u32, bottom: (off.y + h) as u32, back: 1 };
        ctx.UpdateSubresource(&tex, 0, Some(&b), bgra.as_ptr() as _, (w * 4) as u32, 0);
        surface.EndDraw()?;
    }
    Ok(())
}

/// Side of the bezel's black bitmap; the compositor stretches it.
const BEZEL_PX: u32 = 8;

/// Swapchain size for a picture rectangle (whole pixels).
fn pic_size(pic: RRect) -> (u32, u32) {
    (pic.2.round().max(1.0) as u32, pic.3.round().max(1.0) as u32)
}

/// Clip to a rounded rectangle (all four corners alike).
fn set_rrect(clip: &IDCompositionRectangleClip, (x, y, w, h, r): RRect) -> Result<()> {
    unsafe {
        clip.SetLeft2(x)?;
        clip.SetTop2(y)?;
        clip.SetRight2(x + w)?;
        clip.SetBottom2(y + h)?;
        for f in [
            IDCompositionRectangleClip::SetTopLeftRadiusX2,
            IDCompositionRectangleClip::SetTopLeftRadiusY2,
            IDCompositionRectangleClip::SetTopRightRadiusX2,
            IDCompositionRectangleClip::SetTopRightRadiusY2,
            IDCompositionRectangleClip::SetBottomLeftRadiusX2,
            IDCompositionRectangleClip::SetBottomLeftRadiusY2,
            IDCompositionRectangleClip::SetBottomRightRadiusX2,
            IDCompositionRectangleClip::SetBottomRightRadiusY2,
        ] {
            f(clip, r)?;
        }
    }
    Ok(())
}

fn err(msg: String) -> windows::core::Error {
    windows::core::Error::new(E_FAIL, msg)
}

impl Gfx {
    pub fn new(hwnd: HWND, lay: &Layout, gpu: Arc<LiveD3d11Gpu>, ring: Arc<D3d11Nv12VramRing>) -> Result<Gfx> {
        unsafe {
            let raw = gpu.device().as_ptr();
            let device: ID3D11Device = ID3D11Device::from_raw_borrowed(&raw).ok_or_else(|| err("no D3D11 device".into()))?.clone();
            let ctx = device.GetImmediateContext()?;
            let dxgi_dev: IDXGIDevice = device.cast()?;
            let ad = dxgi_dev.GetAdapter()?.GetDesc()?;
            let n = ad.Description.iter().position(|&c| c == 0).unwrap_or(ad.Description.len());
            let adapter = String::from_utf16_lossy(&ad.Description[..n]);
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_dev)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let root = dcomp.CreateVisual()?;

            // Layer 1: bezel. An 8 x 8 black bitmap, scaled to the phone's size
            // and clipped (soft, antialiased edge) to its rounded outline.
            let bezel = dcomp.CreateVisual()?;
            bezel.SetBorderMode(DCOMPOSITION_BORDER_MODE_SOFT)?;
            let bezel_clip = dcomp.CreateRectangleClip()?;
            bezel.SetClip(&bezel_clip)?;
            let black = dcomp.CreateSurface(BEZEL_PX, BEZEL_PX, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
            let mut px = vec![0u8; (BEZEL_PX * BEZEL_PX * 4) as usize];
            px.chunks_mut(4).for_each(|p| p[3] = 255);
            upload(&ctx, &black, BEZEL_PX as i32, BEZEL_PX as i32, &px)?;
            let bezel_fill = dcomp.CreateVisual()?;
            bezel_fill.SetContent(&black)?;
            // Hard edges and nearest sampling: a stretched texel must not fade
            // into its neighbour; only the parent's clip is antialiased.
            bezel_fill.SetBorderMode(DCOMPOSITION_BORDER_MODE_HARD)?;
            bezel_fill.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR)?;
            let bezel_scale = dcomp.CreateScaleTransform()?;
            bezel_fill.SetTransform(&bezel_scale)?;
            bezel.AddVisual(&bezel_fill, true, None)?;
            root.AddVisual(&bezel, true, None)?;

            // Layer 2: video.
            let sc_size = pic_size(lay.pic);
            let factory: IDXGIFactory2 = dxgi_dev.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: sc_size.0,
                Height: sc_size.1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let swapchain = factory.CreateSwapChainForComposition(&device, &desc, None)?;
            let video = dcomp.CreateVisual()?;
            video.SetContent(&swapchain)?;
            video.SetBorderMode(DCOMPOSITION_BORDER_MODE_SOFT)?;
            let video_clip = dcomp.CreateRectangleClip()?;
            video.SetClip(&video_clip)?;
            root.AddVisual(&video, true, &bezel)?;

            // Layer 3: Slint UI. A virtual surface can change size in place.
            let ui_surface = dcomp.CreateVirtualSurface(lay.win_w as u32, lay.win_h as u32, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
            let ui = dcomp.CreateVisual()?;
            ui.SetContent(&ui_surface)?;
            root.AddVisual(&ui, true, &video)?;

            target.SetRoot(&root)?;

            let shader = HdNv12ShaderRenderer::new(&gpu).map_err(err)?;
            let full = Rect { left: 0, top: 0, right: sc_size.0 as i32, bottom: sc_size.1 as i32 };
            let mut g = Gfx {
                gpu,
                ring,
                ctx,
                dcomp,
                _target: target,
                swapchain,
                rtv: None,
                shader,
                bezel_clip,
                bezel_fill,
                bezel_bitmap: black,
                bezel_scale,
                video,
                video_clip,
                ui_surface,
                sc_size,
                has_frame: false,
                last_seq: 0,
                last_src: (0, 0),
                video_dst: full,
                presented: 0,
                adapter,
                empty: [0.0, 0.0, 0.0, 1.0],
                screen: None,
            };
            g.make_rtv()?;
            g.place(lay)?;
            g.clear_video()?;
            g.dcomp.Commit()?;
            Ok(g)
        }
    }

    fn make_rtv(&mut self) -> Result<()> {
        // In D3D11 flip model, buffer 0 is always the current back buffer.
        let back: ID3D11Texture2D = unsafe { self.swapchain.GetBuffer(0)? };
        let back = unsafe { ComPtr::from_raw(back.into_raw()) }.ok_or_else(|| err("no back buffer".into()))?;
        let rtv = self.gpu.create_rtv(&back).map_err(|hr| err(format!("CreateRenderTargetView 0x{:08X}", hr as u32)))?;
        self.rtv = Some(rtv);
        Ok(())
    }

    /// Bezel outline and video position for a layout (no drawing).
    fn place(&self, lay: &Layout) -> Result<()> {
        unsafe {
            let (x, y, w, h, r) = lay.phone;
            set_rrect(&self.bezel_clip, (x, y, w, h, r))?;
            self.bezel_fill.SetOffsetX2(x - 1.0)?;
            self.bezel_fill.SetOffsetY2(y - 1.0)?;
            self.bezel_scale.SetScaleX2((w + 2.0) / BEZEL_PX as f32)?;
            self.bezel_scale.SetScaleY2((h + 2.0) / BEZEL_PX as f32)?;

            let (vx, vy, _, _, vr) = lay.pic;
            let (sw, sh) = self.sc_size;
            self.video.SetOffsetX2(vx)?;
            self.video.SetOffsetY2(vy)?;
            set_rrect(&self.video_clip, (0.0, 0.0, sw as f32, sh as f32, vr))?;
        }
        Ok(())
    }

    /// Move every layer to a new layout: the bezel and the video are only
    /// re-placed, the swapchain gets buffers of the new size and the last
    /// frame is drawn into them at once. The UI surface is resized here and
    /// must be drawn by the caller; then one Commit shows it all together.
    pub fn set_layout(&mut self, lay: &Layout) -> Result<()> {
        let size = pic_size(lay.pic);
        if size != self.sc_size {
            self.rtv = None;
            unsafe {
                self.swapchain.ResizeBuffers(2, size.0, size.1, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))?;
                self.ui_surface.Resize(lay.win_w as u32, lay.win_h as u32)?;
            }
            self.sc_size = size;
            self.make_rtv()?;
            if self.has_frame {
                self.render_latest(true)?;
            } else {
                self.clear_video()?;
            }
        } else {
            unsafe { self.ui_surface.Resize(lay.win_w as u32, lay.win_h as u32)? };
        }
        self.place(lay)
    }

    /// How the last frame filled the picture (numbers only), for --selftest.
    pub fn fit_report(&self) -> String {
        let d = self.video_dst;
        format!(
            "video fit: frame {}x{} into picture {}x{}, drawn at x {}..{} y {}..{} (bars: left {} right {} top {} bottom {})",
            self.last_src.0, self.last_src.1, self.sc_size.0, self.sc_size.1, d.left, d.right, d.top, d.bottom,
            d.left, self.sc_size.0 as i32 - d.right, d.top, self.sc_size.1 as i32 - d.bottom
        )
    }

    /// Paint the bezel one colour (premultiplied BGRA), for --bezel-test.
    pub fn tint_bezel(&self, bgra: [u8; 4]) -> Result<()> {
        let px: Vec<u8> = (0..BEZEL_PX * BEZEL_PX).flat_map(|_| bgra).collect();
        upload(&self.ctx, &self.bezel_bitmap, BEZEL_PX as i32, BEZEL_PX as i32, &px)?;
        self.commit()
    }

    pub fn commit(&self) -> Result<()> {
        unsafe { self.dcomp.Commit() }
    }

    /// Black picture (no phone, or between sessions).
    pub fn clear_video(&mut self) -> Result<()> {
        if let Some(rtv) = &self.rtv {
            self.gpu.clear_rtv(rtv, self.empty);
        }
        self.last_src = (0, 0);
        self.has_frame = false;
        unsafe { self.swapchain.Present(0, DXGI_PRESENT(0)).ok() }
    }

    /// Draw the newest decoded frame, if there is one we have not shown yet.
    pub fn draw_video(&mut self) -> Result<bool> {
        self.render_latest(false)
    }

    /// Draw the newest frame; with `again`, even if it is already on screen
    /// (after the swapchain got new buffers).
    fn render_latest(&mut self, again: bool) -> Result<bool> {
        let Some(rtv) = self.rtv.as_ref() else { return Ok(false) };
        let Some(snap) = self.ring.latest_slot() else { return Ok(false) };
        if snap.frame_seq == self.last_seq && !again {
            return Ok(false);
        }
        self.last_seq = snap.frame_seq;

        let desc = LiveD3d11Gpu::get_texture2d_desc(&snap.texture);
        let mut src = snap.visible_rect;
        if let Some((w, h)) = self.screen {
            // Only when the stream is at full resolution (padding included);
            // a scaled-down stream is left as it is.
            if src.right - src.left >= w as i32 && src.bottom - src.top >= h as i32 {
                src.right = src.left + w as i32;
                src.bottom = src.top + h as i32;
            }
        }
        let (sw, sh) = ((src.right - src.left) as f32, (src.bottom - src.top) as f32);
        let (cw, ch) = (self.sc_size.0 as f32, self.sc_size.1 as f32);
        // Fit, keeping the aspect ratio; the picture is already the phone's shape.
        let k = (cw / sw).min(ch / sh);
        let (dw, dh) = ((sw * k).round(), (sh * k).round());
        let left = ((cw - dw) / 2.0).round() as i32;
        let top = ((ch - dh) / 2.0).round() as i32;
        let dst = Rect { left, top, right: left + dw as i32, bottom: top + dh as i32 };

        self.last_src = (sw as u32, sh as u32);
        let covers = dst.left <= 0 && dst.top <= 0 && dst.right >= cw as i32 && dst.bottom >= ch as i32;
        if !covers {
            // Flip-discard back buffers start undefined: paint the bars black.
            self.gpu.clear_rtv(rtv, [0.0, 0.0, 0.0, 1.0]);
        }
        self.video_dst = dst;
        self.shader
            .render_to_rtv_with_sharpen(&self.gpu, &snap.texture, rtv, desc.width, desc.height, src, dst, 0, snap.color_info, SHARPEN)
            .map_err(err)?;
        // With nothing queued this returns at once; the compositor shows it at the next vblank.
        unsafe { self.swapchain.Present(0, DXGI_PRESENT(0)).ok()? };
        self.presented += 1;
        self.has_frame = true;
        Ok(true)
    }

    /// Upload the UI layer; commits unless the caller batches more changes.
    pub fn upload_ui(&self, w: i32, h: i32, bgra: &[u8], commit: bool) -> Result<()> {
        upload(&self.ctx, &self.ui_surface, w, h, bgra)?;
        if commit {
            self.commit()?;
        }
        Ok(())
    }
}
