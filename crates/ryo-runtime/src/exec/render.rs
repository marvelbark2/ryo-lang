use ryo_value::value::ShellResultData;

use super::{
    CatchHandler, DeferredWork, Executor, ExprKind, HtmlAttr, HtmlNode, RuntimeControl, Value,
    VarRef, truthy,
};

impl Executor {
    #[async_recursion::async_recursion]
    pub(super) async fn render_html_nodes(
        &mut self,
        nodes: &[HtmlNode],
        buf: &mut String,
    ) -> Result<(), RuntimeControl> {
        for node in nodes {
            self.render_html_node(node, buf).await?;
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    async fn render_html_node(
        &mut self,
        node: &HtmlNode,
        buf: &mut String,
    ) -> Result<(), RuntimeControl> {
        match node {
            HtmlNode::Text(text) => {
                buf.push_str(text);
            }
            HtmlNode::Interpolation(expr) => {
                let val = self.eval_expr(expr).await?;
                if let Some(html) = val.as_html() {
                    buf.push_str(html);
                } else {
                    buf.push_str(&html_escape(&val.stringify()));
                }
            }
            HtmlNode::Element {
                tag,
                attrs,
                children,
            } => {
                buf.push('<');
                buf.push_str(tag);
                self.render_html_attrs(attrs, buf).await?;
                buf.push('>');
                if !is_void_element(tag) {
                    self.render_html_nodes(children, buf).await?;
                    buf.push_str("</");
                    buf.push_str(tag);
                    buf.push('>');
                }
            }
            HtmlNode::Component {
                name,
                deferred,
                attrs,
                children,
            } => {
                let saved_state = if self.record_html_chunks {
                    let saved_chunks = std::mem::take(&mut self.html_chunks);
                    let saved_has = self.html_has_chunks;
                    let saved_sender = self.html_chunk_sender.take();
                    self.html_has_chunks = false;
                    Some((saved_chunks, saved_has, saved_sender))
                } else {
                    None
                };
                let mut children_buf = String::new();
                self.render_html_nodes(children, &mut children_buf).await?;

                if let Some((saved_chunks, saved_has, saved_sender)) = saved_state {
                    let child_chunks = std::mem::take(&mut self.html_chunks);
                    self.html_chunks = saved_chunks;
                    self.html_has_chunks = saved_has;
                    self.html_chunk_sender = saved_sender;
                    if !child_chunks.is_empty() {
                        let mut combined_children = child_chunks.concat();
                        combined_children.push_str(&children_buf);
                        children_buf = combined_children;
                    }
                }

                let children_val = if children_buf.is_empty() {
                    Value::null()
                } else {
                    Value::html(&children_buf)
                };

                let mut arg_vals = Vec::new();
                for attr in attrs {
                    match attr {
                        HtmlAttr::Static { value, .. } => {
                            arg_vals.push(Value::str(value.as_str()));
                        }
                        HtmlAttr::Dynamic { value, .. } => {
                            arg_vals.push(self.eval_expr(value).await?);
                        }
                    }
                }
                arg_vals.push(children_val);

                let is_streaming_boundary =
                    *deferred && self.record_html_chunks && self.html_render_depth >= 1;

                if is_streaming_boundary {
                    let fn_idx = self.funcs.get_index(name).ok_or_else(|| {
                        RuntimeControl::Error(format!("Unknown component '{name}'"))
                    })?;
                    let id = self.deferred_id_counter;
                    self.deferred_id_counter += 1;
                    buf.push_str("<div id=\"ryo-d-");
                    buf.push_str(&id.to_string());
                    buf.push_str("\" style=\"display:contents\">");
                    buf.push_str(&children_buf);
                    buf.push_str("</div>");
                    self.deferred_queue.push(DeferredWork::Component {
                        id,
                        fn_idx,
                        args: arg_vals,
                    });
                } else {
                    let result = if let Some(fn_idx) = self.funcs.get_index(name) {
                        self.execute_user_fn_owned(fn_idx, arg_vals).await?
                    } else {
                        return Err(RuntimeControl::Error(format!("Unknown component '{name}'")));
                    };

                    let rendered = if let Some(html) = result.as_html() {
                        html.to_string()
                    } else {
                        html_escape(&result.stringify())
                    };
                    buf.push_str(&rendered);
                }
            }
            HtmlNode::If { cond, then_, else_ } => {
                let val = self.eval_expr(cond).await?;
                if truthy(&val) {
                    self.render_html_nodes(then_, buf).await?;
                } else {
                    self.render_html_nodes(else_, buf).await?;
                }
            }
            HtmlNode::ForIn {
                var_id,
                variable,
                iterable,
                body,
                fallback,
                streamed,
            } => {
                let var_slot: Option<u16> = {
                    let vid = var_id.0 as usize;
                    if vid < self.resolutions.len() {
                        if let Some(VarRef::Local(slot)) = self.resolutions[vid] {
                            Some(slot)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };

                let is_streaming_boundary =
                    *streamed && self.record_html_chunks && self.html_render_depth >= 1;

                if is_streaming_boundary {
                    let outer_frame_base = self.frames.last().map(|f| f.base);
                    let iter_val = self.eval_expr(iterable).await?;

                    let id = self.deferred_id_counter;
                    self.deferred_id_counter += 1;

                    buf.push_str("<div id=\"ryo-for-");
                    buf.push_str(&id.to_string());
                    buf.push_str("\" style=\"display:contents\">");
                    if !fallback.is_empty() {
                        self.render_html_nodes(fallback, buf).await?;
                    }
                    buf.push_str("</div>");

                    self.deferred_queue.push(DeferredWork::ForIn {
                        id,
                        var_slot,
                        variable: variable.clone(),
                        iterable: iter_val,
                        body: body.clone(),
                        outer_frame_base,
                    });
                    return Ok(());
                }

                let iter_val = self.eval_expr(iterable).await?;
                let items = if let Some(list) = iter_val.as_list() {
                    list.clone()
                } else if iter_val.as_stream().is_some() || iter_val.as_lazy_stream().is_some() {
                    if iter_val.as_lazy_stream().is_some() {
                        self.materialize_pipeline(&iter_val, &[], None).await?
                    } else {
                        self.collect_stream_items(&iter_val, None).await?
                    }
                } else {
                    return Err(RuntimeControl::Error(
                        "for..in in html block requires a list or stream".into(),
                    ));
                };

                for item in &items {
                    if let (Some(slot), Some(frame)) = (var_slot, self.frames.last()) {
                        self.locals_slab[frame.base + slot as usize] = item.clone();
                        self.render_html_nodes(body, buf).await?;
                    } else {
                        self.env.begin_scope();
                        self.env.define(variable.clone(), item.clone());
                        self.render_html_nodes(body, buf).await?;
                        self.env.end_scope();
                    }
                }
            }
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    async fn render_html_attrs(
        &mut self,
        attrs: &[HtmlAttr],
        buf: &mut String,
    ) -> Result<(), RuntimeControl> {
        for attr in attrs {
            match attr {
                HtmlAttr::Static { name, value } => {
                    if value.is_empty() {
                        buf.push(' ');
                        buf.push_str(name);
                    } else {
                        buf.push(' ');
                        buf.push_str(name);
                        buf.push_str("=\"");
                        buf.push_str(&html_escape_attr(value));
                        buf.push('"');
                    }
                }
                HtmlAttr::Dynamic { name, value } => {
                    let val = self.eval_expr(value).await?;
                    if val.is_null() || val.as_bool() == Some(false) {
                        continue;
                    }
                    if val.as_bool() == Some(true) {
                        buf.push(' ');
                        buf.push_str(name);
                        continue;
                    }
                    buf.push(' ');
                    buf.push_str(name);
                    buf.push_str("=\"");
                    buf.push_str(&html_escape_attr(&val.stringify()));
                    buf.push('"');
                }
            }
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    pub(super) async fn run_catch_handler(
        &mut self,
        handler: &CatchHandler,
        error_val: Value,
    ) -> Result<Value, RuntimeControl> {
        match handler {
            CatchHandler::Block(param, b) => {
                self.env.begin_scope();
                if let Some(name) = param {
                    self.env.define(name.clone(), error_val);
                }
                let stmts = &b.stmts;
                let (init, last) = if stmts.is_empty() {
                    (&stmts[..], None)
                } else {
                    (&stmts[..stmts.len() - 1], Some(&stmts[stmts.len() - 1]))
                };

                for s in init {
                    if let Err(ctrl) = self.execute_stmt(s).await {
                        self.env.end_scope();
                        return Err(ctrl);
                    }
                }

                let result = match last {
                    Some(super::Stmt::Expr { expr, .. }) => match self.eval_expr(expr).await {
                        Ok(v) => Ok(v),
                        Err(ctrl) => {
                            self.env.end_scope();
                            return Err(ctrl);
                        }
                    },
                    Some(other) => {
                        if let Err(ctrl) = self.execute_stmt(other).await {
                            self.env.end_scope();
                            return Err(ctrl);
                        }
                        Ok(Value::null())
                    }
                    None => Ok(Value::null()),
                };

                self.env.end_scope();
                result
            }
            CatchHandler::Arrow(param, e) => {
                if let Some(name) = param {
                    self.env.begin_scope();
                    self.env.define(name.clone(), error_val);
                    let result = self.eval_expr(e).await;
                    self.env.end_scope();
                    result
                } else {
                    self.eval_expr(e).await
                }
            }
        }
    }

    pub(super) async fn eval_sh_cmd(
        &mut self,
        parts: &[super::Expr],
    ) -> Result<Value, RuntimeControl> {
        let mut argv: Vec<String> = Vec::new();
        for part in parts {
            match &part.kind {
                ExprKind::Str(s) => {
                    for word in s.split_whitespace() {
                        argv.push(word.to_string());
                    }
                }
                _ => {
                    let val = self.eval_expr(part).await?;
                    argv.push(val.stringify());
                }
            }
        }

        if argv.is_empty() {
            return Ok(Value::shell_result(ShellResultData {
                ok: true,
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            }));
        }

        let program = argv.remove(0);
        let output = tokio::process::Command::new(&program)
            .args(&argv)
            .output()
            .await
            .map_err(|e| RuntimeControl::Error(format!("sh: failed to start {program:?}: {e}")))?;

        let code = output.status.code().unwrap_or(-1) as i64;
        let ok = output.status.success();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        Ok(Value::shell_result(ShellResultData {
            ok,
            code,
            stdout,
            stderr,
        }))
    }
}

pub(super) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

fn html_escape_attr(s: &str) -> String {
    html_escape(s)
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}
