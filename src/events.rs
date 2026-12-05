use crate::sstv::SstvMode;

#[derive(Debug, Clone)]
pub enum SignalEvent {
    /// 侦测到一个完整的VIS码（包含前导音和停止位）
    CompleteVisCodeDetected {
        mode: SstvMode,
        end_position: usize, // VIS码停止位的结束样本位置
        confidence: f32,
    },
    /// 侦测到不完整的VIS码（缺少前导音或停止位）
    IncompleteVisCodeDetected {
        mode: SstvMode,
        end_position: usize, // VIS码的结束样本位置
        confidence: f32,
    },
    /// 侦测到稳定重复的同步脉冲
    StableSyncDetected {
        line_duration_ms: usize, // 猜测的行周期（毫秒）
        current_sync_pos: usize, // 最新一个同步脉冲的位置
        confidence: f32,         // 周期直方图的置信度
    },
    /// 向后兼容：通用VIS码检测事件
    VisCodeDetected {
        mode: SstvMode,
        end_position: usize,
        confidence: f32,
    },
}