use std::ffi::CStr;
use std::hint;
use std::sync::Arc;
use std::time::{Duration, Instant};

use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use truvis_render_runtime::RenderRuntime;

use crate::input_event::InputEvent;
use crate::render_thread_control::{RenderThreadControl, RenderThreadInit};
use crate::renderer::Renderer;

/// 唯一合法的完整渲染生命周期与帧执行器。
pub struct RenderLoop {
    render_runtime: Option<RenderRuntime>,
    input_events: Vec<InputEvent>,
    renderer: Box<dyn Renderer>,
    scale_factor: f64,
    pending_scale_factor: Option<f64>,
}

impl RenderLoop {
    fn new(renderer: Box<dyn Renderer>) -> Self {
        Self {
            render_runtime: None,
            input_events: Vec::new(),
            renderer,
            scale_factor: 1.0,
            pending_scale_factor: None,
        }
    }

    pub fn run(control: Arc<RenderThreadControl>, init: RenderThreadInit, renderer: Box<dyn Renderer>) {
        tracy_client::set_thread_name!("RenderThread");

        let mut render_loop = Self::new(renderer);
        render_loop.init_after_window(init.raw_display, init.raw_window, init.scale_factor, init.initial_size);

        let mut last_built_size = init.initial_size;
        let mut last_seen_resize_generation = control.resize_generation();
        let mut pending_resize_since: Option<Instant> = None;
        const RESIZE_DEBOUNCE: Duration = Duration::from_millis(80);
        const FRAME_LIMIT_POLL_INTERVAL: Duration = Duration::from_millis(1);
        const FRAME_LIMIT_SPIN_THRESHOLD: Duration = Duration::from_millis(1);

        while !control.exit_requested() {
            while !control.exit_requested() {
                let Some(event) = control.try_receive_input() else {
                    break;
                };
                render_loop.push_input_event(event);
            }
            if control.exit_requested() {
                break;
            }

            let resize_generation = control.resize_generation();
            if resize_generation != last_seen_resize_generation {
                last_seen_resize_generation = resize_generation;
                pending_resize_since = Some(Instant::now());
            }

            let [width, height] = control.latest_size();
            if width == 0 || height == 0 {
                std::thread::park_timeout(Duration::from_millis(1));
                continue;
            }

            if [width, height] != last_built_size && pending_resize_since.is_none() {
                pending_resize_since = Some(Instant::now());
            }

            if let Some(resize_since) = pending_resize_since {
                if resize_since.elapsed() < RESIZE_DEBOUNCE {
                    std::thread::park_timeout(Duration::from_millis(1));
                    continue;
                }

                render_loop.recreate_swapchain_if_needed([width, height]);
                last_built_size = [width, height];
                pending_resize_since = None;
            }

            if render_loop.has_pending_swapchain_recreate() {
                render_loop.recreate_swapchain_if_needed([width, height]);
                last_built_size = [width, height];
            }

            if let Some(remaining) = render_loop.remaining_until_render() {
                if remaining > FRAME_LIMIT_SPIN_THRESHOLD {
                    let _span = tracy_client::span!("RenderLoop::frame_limit_park");
                    std::thread::park_timeout(FRAME_LIMIT_POLL_INTERVAL);
                    continue;
                }

                if !remaining.is_zero() {
                    let _span = tracy_client::span!("RenderLoop::frame_limit_spin");
                    while render_loop.remaining_until_render().is_some_and(|remaining| !remaining.is_zero()) {
                        hint::spin_loop();
                    }
                    continue;
                }
            }

            render_loop.apply_pending_reconfigure();
            render_loop.apply_pending_scale_factor();
            render_loop.run_frame();
        }

        log::info!("RenderThread: exit flag observed, destroying resources.");
        render_loop.shutdown();
    }

    fn new_render_runtime(raw_display_handle: RawDisplayHandle, enable_streamline: bool) -> RenderRuntime {
        let extra_instance_ext = ash_window::enumerate_required_extensions(raw_display_handle)
            .unwrap()
            .iter()
            .map(|ext| unsafe { CStr::from_ptr(*ext) })
            .collect();

        RenderRuntime::new(extra_instance_ext, enable_streamline)
    }

    fn init_after_window(
        &mut self,
        raw_display: RawDisplayHandle,
        raw_window: RawWindowHandle,
        scale_factor: f64,
        window_size: [u32; 2],
    ) {
        assert!(scale_factor.is_finite() && scale_factor > 0.0, "invalid initial window scale factor");
        self.scale_factor = scale_factor;
        let enable_streamline = self.renderer.requires_streamline();
        let mut render_runtime = Self::new_render_runtime(raw_display, enable_streamline);
        let initial_caps = self.renderer.initial_base_capabilities();
        render_runtime.reconfigure_capabilities(initial_caps);
        let mut init_ctx = render_runtime.init_after_window(raw_display, raw_window, window_size, scale_factor);
        self.renderer.init(&mut init_ctx);
        drop(init_ctx);
        self.render_runtime = Some(render_runtime);
    }

    fn run_frame(&mut self) {
        let _span = tracy_client::span!("RenderLoop::run_frame");
        let Self {
            render_runtime,
            input_events,
            renderer,
            ..
        } = self;
        let render_runtime = render_runtime.as_mut().expect("RenderRuntime missing in RenderLoop::run_frame");

        {
            let _span = tracy_client::span!("RenderLoop::begin_frame");
            render_runtime.begin_frame();
        }

        {
            let _span = tracy_client::span!("RenderLoop::input");
            let input_events = std::mem::take(input_events);
            renderer.on_input(&input_events);
        }

        {
            let _span = tracy_client::span!("RenderLoop::update");
            let mut update_ctx = render_runtime.update_phase();
            renderer.update(&mut update_ctx);
        }

        {
            let _span = tracy_client::span!("RenderLoop::sync_render_extent");
            if let Some(mut gpu_ctx) = render_runtime.sync_render_extent() {
                renderer.on_resize(&mut gpu_ctx);
            }
        }

        if !render_runtime.current_frame_has_present_target() {
            {
                let _span = tracy_client::span!("RenderLoop::skip_present_target");
                log::debug!("RenderLoop skips render/present because current frame has no acquired swapchain image.");
                render_runtime.signal_current_frame_complete();
            }
            {
                let _span = tracy_client::span!("RenderLoop::end_frame");
                render_runtime.end_frame();
            }
            tracy_client::frame_mark();
            return;
        }

        {
            let _span = tracy_client::span!("RenderLoop::prepare_base");
            let frame_input = renderer.render_frame_input(render_runtime.frame_state());
            render_runtime.prepare_base(&frame_input);
        }
        {
            let _span = tracy_client::span!("RenderLoop::prepare_render_world");
            let prepare_ctx = render_runtime.prepare_ctx();
            renderer.prepare_render_world(&prepare_ctx);
        }

        {
            let _span = tracy_client::span!("RenderLoop::render");
            let render_ctx = render_runtime.render_ctx();
            let scene_submitted = renderer.render(&render_ctx);
            render_runtime.finish_rendered_frame(scene_submitted);
        }

        {
            let _span = tracy_client::span!("RenderLoop::present");
            render_runtime.present();
        }
        {
            let _span = tracy_client::span!("RenderLoop::end_frame");
            render_runtime.end_frame();
        }
        tracy_client::frame_mark();
    }

    fn push_input_event(&mut self, event: InputEvent) {
        if let InputEvent::ScaleFactorChanged { scale_factor } = event {
            assert!(scale_factor.is_finite() && scale_factor > 0.0, "invalid window scale factor");
            self.pending_scale_factor = Some(scale_factor);
        } else {
            self.input_events.push(event);
        }
    }

    fn apply_pending_reconfigure(&mut self) {
        if !self.renderer.has_pending_reconfigure() {
            return;
        }
        let runtime = self.render_runtime.as_mut().expect("RenderRuntime missing for reconfigure");
        let mut ctx = runtime.reconfigure_phase();
        self.renderer.reconfigure(&mut ctx);
    }

    fn apply_pending_scale_factor(&mut self) {
        let Some(scale_factor) = self.pending_scale_factor.take() else {
            return;
        };
        if scale_factor == self.scale_factor {
            return;
        }
        let runtime = self.render_runtime.as_mut().expect("RenderRuntime missing for scale factor update");
        let mut ctx = runtime.resource_rebuild_ctx();
        self.renderer.on_scale_factor_changed(scale_factor, &mut ctx);
        self.scale_factor = scale_factor;
    }

    fn recreate_swapchain_if_needed(&mut self, new_size: [u32; 2]) {
        let _span = tracy_client::span!("RenderLoop::recreate_swapchain_if_needed");
        let Some(mut gpu_ctx) = self
            .render_runtime
            .as_mut()
            .expect("RenderRuntime missing in RenderLoop::recreate_swapchain_if_needed")
            .handle_resize(new_size)
        else {
            return;
        };
        self.renderer.on_resize(&mut gpu_ctx);
    }

    fn remaining_until_render(&self) -> Option<Duration> {
        self.render_runtime
            .as_ref()
            .expect("RenderRuntime missing in RenderLoop::remaining_until_render")
            .remaining_until_render()
    }

    fn has_pending_swapchain_recreate(&self) -> bool {
        self.render_runtime
            .as_ref()
            .expect("RenderRuntime missing in RenderLoop::has_pending_swapchain_recreate")
            .has_pending_swapchain_recreate()
    }

    fn shutdown(&mut self) {
        if let Some(render_runtime) = self.render_runtime.as_mut() {
            render_runtime.wait_idle();
            let mut gpu_ctx = render_runtime.gpu_resource_ctx();
            self.renderer.shutdown(&mut gpu_ctx);
        }
        if let Some(render_runtime) = self.render_runtime.take() {
            render_runtime.destroy();
        }
    }
}
