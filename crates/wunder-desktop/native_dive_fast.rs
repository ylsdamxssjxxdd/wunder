//! Dive 零模型快指令的原生 façade。

use super::NativeDesktop;
use anyhow::Result;
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct NativeDiveFastOutcome {
    pub action: String,
    pub summary: String,
    pub dry_run: bool,
    pub fingerprint: String,
    pub elapsed_ms: u64,
}

impl NativeDesktop {
    /// 完整匹配时直接执行；未匹配返回 `None`，由调用方继续模型链路。
    pub fn try_dive_fast_action(&self, text: String) -> Result<Option<NativeDiveFastOutcome>> {
        let config = self.runtime.block_on(self.state().config_store.get());
        let started = Instant::now();
        let result = wunder_server::dive_fast::try_execute_dive_fast_action(&config, &text)?;
        Ok(result.map(|result| NativeDiveFastOutcome {
            action: result.action,
            summary: result.summary,
            dry_run: result.dry_run,
            fingerprint: result.fingerprint,
            elapsed_ms: started.elapsed().as_millis() as u64,
        }))
    }

    /// Early 仅允许运行时白名单中的幂等动作。
    pub fn try_dive_early_fast_action(&self, text: String) -> Result<Option<NativeDiveFastOutcome>> {
        let config = self.runtime.block_on(self.state().config_store.get());
        let started = Instant::now();
        let result = wunder_server::dive_fast::try_execute_early_dive_fast_action(&config, &text)?;
        Ok(result.map(|result| NativeDiveFastOutcome {
            action: result.action,
            summary: result.summary,
            dry_run: result.dry_run,
            fingerprint: result.fingerprint,
            elapsed_ms: started.elapsed().as_millis() as u64,
        }))
    }
}
