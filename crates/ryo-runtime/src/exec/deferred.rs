use super::{
    CallFrame, DeferredWork, Executor, HtmlNode, RuntimeControl, StreamMode, Value, html_escape,
};

impl Executor {
    /// Emit a chunk: send through channel if streaming, otherwise collect in vec.
    pub(super) async fn flush_html_chunk(&mut self, chunk: String) {
        self.html_has_chunks = true;
        if let Some(tx) = &self.html_chunk_sender {
            let _ = tx.send(chunk).await;
        } else {
            self.html_chunks.push(chunk);
        }
    }

    /// Execute queued deferred work and stream each result as plain HTML chunks.
    pub(super) async fn process_deferred_queue(&mut self) -> Result<(), RuntimeControl> {
        let queue = std::mem::take(&mut self.deferred_queue);
        for work in queue {
            match work {
                DeferredWork::Component { id, fn_idx, args } => {
                    self.html_render_depth = 1;
                    let result = self.execute_user_fn(fn_idx, &args).await?;
                    self.html_render_depth = 0;
                    let rendered = if let Some(html) = result.as_html() {
                        html.to_string()
                    } else {
                        html_escape(&result.stringify())
                    };
                    let swap = format!(
                        "<div id=\"ryo-content-{id}\" style=\"display:contents\">{html}</div>",
                        id = id,
                        html = rendered,
                    );
                    self.flush_html_chunk(swap).await;
                }
                DeferredWork::ForIn {
                    id,
                    var_slot,
                    variable,
                    iterable,
                    body,
                    outer_frame_base,
                } => {
                    self.html_render_depth = 1;
                    self.process_deferred_for_in(
                        id,
                        var_slot,
                        &variable,
                        &iterable,
                        &body,
                        outer_frame_base,
                    )
                    .await?;
                    self.html_render_depth = 0;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn run_deferred_blocks(&mut self, defer_addrs: Vec<usize>) {
        let saved_cancel_flag = self.cancel_flag.take();
        {
            let _cancel_scope = ryo_builtins::enter_cancel_scope(None);
            for addr in defer_addrs.into_iter().rev() {
                let blk_ptr = addr as *const ryo_compiler::ast::Block;
                let _ = unsafe { self.execute_block(&*blk_ptr).await };
            }
        }
        self.cancel_flag = saved_cancel_flag;
    }

    /// Process a single deferred `@for`: lazily iterate the source and stream
    /// each rendered row directly as an HTTP chunk using `<template>` + `<script>`
    /// DOM injection so rows appear immediately as each value is emitted.
    async fn process_deferred_for_in(
        &mut self,
        id: usize,
        var_slot: Option<u16>,
        variable: &str,
        iterable: &Value,
        body: &[HtmlNode],
        outer_frame_base: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        let variable = variable.to_string();
        let body_nodes = body.to_vec();

        let make_row_chunk = |for_id: usize, row_html: &str| -> String {
            let mut chunk = String::new();
            chunk.push_str("<template id=\"ryo-t-");
            chunk.push_str(&for_id.to_string());
            chunk.push_str("\">");
            chunk.push_str(row_html);
            chunk.push_str("</template>");
            chunk.push_str("<script>(function(){");
            chunk.push_str("var t=document.getElementById('ryo-t-");
            chunk.push_str(&for_id.to_string());
            chunk.push_str("');if(!t)return;");
            chunk.push_str("var d=document.getElementById('ryo-for-");
            chunk.push_str(&for_id.to_string());
            chunk.push_str("');");
            chunk.push_str("var s=d&&d.nextElementSibling;");
            chunk.push_str("while(s&&s.tagName!=='TABLE')s=s.nextElementSibling;");
            chunk.push_str("(s?s.tBodies[0]||s:d||document.body)");
            chunk.push_str(".insertAdjacentHTML('beforeend',t.innerHTML);");
            chunk.push_str("t.remove()");
            chunk.push_str("})()</script>");
            chunk
        };

        if let Some(stream_def) = iterable.as_stream() {
            let stream_body = stream_def.body.clone();
            let saved_env = stream_def.env_snapshot.clone();
            let captured_locals = stream_def.locals_snapshot.clone();

            let prev_env = std::mem::replace(&mut self.env, saved_env);
            let base = self.locals_slab.len();
            let prev_frames = self.frames.clone();
            self.locals_slab.extend_from_slice(&captured_locals);
            self.frames.push(CallFrame { base });
            self.env.begin_scope();

            let mode = StreamMode::Render {
                body: std::sync::Arc::new(body_nodes),
                variable: std::sync::Arc::from(variable.as_str()),
                var_slot,
                frame_base: outer_frame_base,
                for_id: id,
            };

            let mut dummy_items = Vec::new();
            let result = self
                .execute_stream_block_unified(&stream_body, &mut dummy_items, None, mode)
                .await;

            self.env.end_scope();
            self.frames = prev_frames;
            self.locals_slab.truncate(base);
            self.env = prev_env;

            match result {
                Ok(())
                | Err(RuntimeControl::Break)
                | Err(RuntimeControl::Return(_))
                | Err(RuntimeControl::Continue) => {}
                Err(e) => return Err(e),
            }
        } else {
            let items: Vec<Value> = if let Some(list) = iterable.as_list() {
                list.clone()
            } else {
                match self.materialize_pipeline(iterable, &[], None).await {
                    Ok(v) => v,
                    Err(e) => return Err(e),
                }
            };

            for item in items {
                let mut row_buf = String::new();
                if let (Some(slot), Some(base)) = (var_slot, outer_frame_base) {
                    self.locals_slab[base + slot as usize] = item;
                    self.render_html_nodes(body, &mut row_buf).await?;
                } else {
                    self.env.begin_scope();
                    self.env.define(variable.clone(), item);
                    self.render_html_nodes(body, &mut row_buf).await?;
                    self.env.end_scope();
                }
                if !row_buf.is_empty() {
                    let chunk = make_row_chunk(id, &row_buf);
                    self.flush_html_chunk(chunk).await;
                }
            }
        }

        Ok(())
    }
}
