use truvis_render_runtime::RenderViewAccumSignature;

/// Truvis 主视图相机签名未变的连续 update 计数，仅供 UI 诊断。
#[derive(Copy, Clone, Default)]
pub(crate) struct ViewAccumState {
    last_signature: Option<RenderViewAccumSignature>,
    accum_frames_num: usize,
}

impl ViewAccumState {
    pub(crate) fn update(&mut self, signature: RenderViewAccumSignature) {
        if self.last_signature == Some(signature) {
            self.accum_frames_num = self.accum_frames_num.saturating_add(1);
        } else {
            self.last_signature = Some(signature);
            self.accum_frames_num = 0;
        }
    }

    pub(crate) fn reset(&mut self) {
        self.last_signature = None;
        self.accum_frames_num = 0;
    }

    pub(crate) fn accum_frames_num(&self) -> usize {
        self.accum_frames_num
    }
}
