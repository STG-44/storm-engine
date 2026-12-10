//! Shared scene and transition rendering for the window and PNG output.
use anyhow::{Result, ensure};
use std::rc::Rc;
use storm_core::EntityId;
use storm_render::model::WaterRingsDraw;
use storm_render::model::{
    CelestialDraw, CoastFoamDraw, LightningDraw, LocationSpriteDraw, OrbitCamera, RainDraw,
    SkyDraw, SunDraw,
};
use storm_render::{
    Frame, Gpu,
    color::{ColorCorrection, ColorPass},
    fade::{FadeCompositor, FadeDraw},
    interface_text::{InterfaceDraw, InterfaceRenderer},
    loading::{LoadingPictures, LoadingScreen},
    screenshot::{SIDE, ScreenshotPass},
};
use storm_runtime::{
    NativeHost,
    interface::LoadingProgress,
    model::{AtmosphereDraws, Draw, ModelScenes, Models},
};

pub(crate) struct SceneFrame<'a> {
    pub draws: &'a [Draw],
    pub camera: Option<OrbitCamera>,
    pub live: &'a [EntityId],
    pub seconds: f32,
    pub pictures: Option<Rc<LoadingPictures>>,
    pub interface: Vec<InterfaceDraw>,
    pub fades: &'a [FadeDraw],
    pub correction: Option<ColorCorrection>,
    pub sea: Option<storm_runtime::sea::Surface>,
    pub coast_foam: Vec<CoastFoamDraw>,
    pub water_rings: Vec<WaterRingsDraw>,
    pub rain: Vec<RainDraw>,
    pub sun: Vec<SunDraw>,
    pub lightning: Vec<LightningDraw>,
    pub astronomy: Vec<CelestialDraw>,
    pub sky: Option<SkyDraw>,
    pub lamp_flies: Option<LocationSpriteDraw>,
    pub character_splashes: Option<LocationSpriteDraw>,
}

pub(crate) struct SceneRenderer {
    format: wgpu::TextureFormat,
    models: ModelScenes,
    loading: Option<(Option<Rc<LoadingPictures>>, LoadingScreen)>,
    interface: Option<InterfaceRenderer>,
    fade: FadeCompositor,
    color: ColorPass,
    screenshot: Option<ScreenshotPass>,
}

impl SceneRenderer {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Self {
        Self {
            format,
            models: ModelScenes::new(format),
            loading: None,
            interface: None,
            fade: FadeCompositor::new(gpu, format),
            color: ColorPass::new(format),
            screenshot: None,
        }
    }

    fn prepare_loading(&mut self, gpu: &Gpu, pictures: Option<Rc<LoadingPictures>>) -> Result<()> {
        let unchanged =
            self.loading
                .as_ref()
                .is_some_and(|(cached, _)| match (cached, &pictures) {
                    (Some(old), Some(new)) => Rc::ptr_eq(old, new),
                    (None, None) => true,
                    _ => false,
                });
        if !unchanged {
            let screen = LoadingScreen::new(
                gpu,
                self.format,
                pictures.as_deref().unwrap_or(&LoadingPictures::default()),
            )?;
            self.loading = Some((pictures, screen));
        }
        Ok(())
    }

    pub fn prune(&mut self, live: &[EntityId]) {
        self.models.prune(live);
    }

    pub fn needs_capture(&self, fades: &[FadeDraw]) -> bool {
        self.fade.needs_capture(fades)
    }

    pub fn capture(&mut self, gpu: &Gpu, size: [u32; 2], frame: &SceneFrame<'_>) -> Result<()> {
        if self.needs_capture(frame.fades) {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            self.encode(gpu, &mut encoder, None, size, frame)?;
            gpu.queue.submit([encoder.finish()]);
        }
        Ok(())
    }

    pub fn screenshot(
        &mut self,
        gpu: &Gpu,
        [width, height]: [u32; 2],
        seconds: f32,
        host: &NativeHost,
        models: &Models,
    ) -> Result<Frame> {
        let limit = gpu.device.limits().max_texture_dimension_2d;
        ensure!(
            (1..=limit).contains(&width) && (1..=limit).contains(&height),
            "invalid screenshot viewport"
        );
        let source = self.color.source(gpu, [width, height]);
        let fades = host.fade_draws();
        let frame = SceneFrame {
            draws: &models.draws()?,
            live: &models.live_ids()?,
            seconds,
            pictures: host.loading_draw(),
            fades: fades.as_deref().unwrap_or_default(),
            // The display ramp is applied after the original capture.
            correction: None,
            sea: host.sea_draw(),
            camera: host.authored_camera(),
            interface: host.interface_draws(),
            coast_foam: host.coast_foam_draws(),
            water_rings: host.water_rings_draws(),
            rain: host.rain_draws(),
            sun: host.sun_draws(),
            lightning: host.lightning_draws(),
            astronomy: host.astronomy_draws(),
            sky: host.sky_draw(),
            lamp_flies: host.lamp_flies_draw(),
            character_splashes: host.character_splashes_draw(),
        };
        storm_render::render_offscreen_with(gpu, SIDE, SIDE, seconds, |encoder, target| {
            self.encode(gpu, encoder, Some(&source), [width, height], &frame)?;
            self.screenshot
                .get_or_insert_with(|| ScreenshotPass::new(gpu))
                .encode(gpu, encoder, &source, target);
            Ok(())
        })
    }

    pub fn encode(
        &mut self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: Option<&wgpu::TextureView>,
        [width, height]: [u32; 2],
        frame: &SceneFrame<'_>,
    ) -> Result<()> {
        self.models.set_authored_camera(frame.camera.clone());
        self.models.prepare(gpu, frame.draws, frame.live)?;
        if let Some(pictures) = &frame.pictures {
            self.prepare_loading(gpu, Some(pictures.clone()))?;
        } else {
            self.loading = None;
        }
        let uncorrected = target
            .zip(frame.correction)
            .map(|_| self.color.source(gpu, [width, height]));
        self.fade.encode_scene(
            gpu,
            encoder,
            uncorrected.as_ref().or(target),
            [width, height],
            frame.fades,
            |encoder, view| {
                if frame.sea.is_some()
                    || !frame.rain.is_empty()
                    || !frame.sun.is_empty()
                    || !frame.lightning.is_empty()
                    || !frame.astronomy.is_empty()
                    || frame.sky.is_some()
                    || frame.lamp_flies.is_some()
                    || frame.character_splashes.is_some()
                {
                    self.models.encode_configured(
                        gpu,
                        encoder,
                        view,
                        [width, height],
                        frame.seconds,
                        frame.sea.as_ref(),
                        AtmosphereDraws {
                            coast_foam: &frame.coast_foam,
                            water_rings: &frame.water_rings,
                            rain: &frame.rain,
                            sun: &frame.sun,
                            lightning: &frame.lightning,
                            astronomy: &frame.astronomy,
                            sky: frame.sky.as_ref(),
                            lamp_flies: frame.lamp_flies.as_ref(),
                            character_splashes: frame.character_splashes.as_ref(),
                        },
                    )?;
                } else {
                    self.models
                        .encode(gpu, encoder, view, width, height, frame.seconds)?;
                }
                if !frame.interface.is_empty() || self.interface.is_some() {
                    self.interface
                        .get_or_insert_with(|| InterfaceRenderer::new(gpu, self.format))
                        .encode(gpu, encoder, view, [width, height], &frame.interface)?;
                }
                if let Some((_, screen)) = &self.loading {
                    screen.encode(gpu, encoder, view, [width, height]);
                }
                Ok(())
            },
        )?;
        if let (Some(source), Some(target), Some(correction)) =
            (&uncorrected, target, frame.correction)
        {
            self.color.encode(gpu, encoder, source, target, correction);
        }
        self.models.prune(frame.live);
        Ok(())
    }

    pub fn encode_progress(
        &mut self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: [u32; 2],
        progress: &LoadingProgress,
        correction: Option<ColorCorrection>,
    ) -> Result<()> {
        self.prepare_loading(gpu, progress.pictures.clone())?;
        let (_, screen) = self.loading.as_ref().expect("loading screen prepared");
        if let Some(correction) = correction {
            let source = self.color.source(gpu, size);
            screen.encode_progress(gpu, encoder, &source, size, progress.phase);
            self.color.encode(gpu, encoder, &source, target, correction);
        } else {
            screen.encode_progress(gpu, encoder, target, size, progress.phase);
        }
        Ok(())
    }
}
