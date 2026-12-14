use crate::domain::billing::ResponseMeasurement;
use serde_json::Value;

const MAX_EVENT_BYTES: usize = 1024 * 1024;

#[derive(Default)]
pub(crate) struct GeminiObserver {
    line_byte_array: Vec<u8>,
    frame_byte_array: Vec<u8>,
    event_byte_array: Vec<u8>,
    has_data: bool,
    event_name: Option<String>,
    after_cr: bool,
    terminal_frame: Option<Vec<u8>>,
    response_id: Option<String>,
    measurement: ResponseMeasurement,
    is_rejected: bool,
    has_finished: bool,
}

impl GeminiObserver {
    pub(crate) fn measurement(&self) -> ResponseMeasurement {
        let mut measurement = self.measurement.clone();
        if !self.has_finished {
            measurement.usage = Default::default();
        }
        measurement.unsupported_pricing = true;
        measurement
    }

    pub(crate) fn is_rejected(&self) -> bool {
        self.is_rejected
    }

    pub(crate) fn has_pending_terminal(&self) -> bool {
        self.terminal_frame.is_some()
    }

    fn observe_event(&mut self) -> Result<bool, &'static str> {
        if self.terminal_frame.is_some() {
            return Err("parse_failed");
        }
        if self
            .event_name
            .as_deref()
            .is_some_and(|name| name != "message")
        {
            return Err("unsupported_format");
        }
        let payload: Value =
            serde_json::from_slice(&self.event_byte_array).map_err(|_| "parse_failed")?;
        let observed = super::response::observe_chunk(&payload, true)?;
        if let Some(model) = &observed.measurement.actual_model {
            if self
                .measurement
                .actual_model
                .as_ref()
                .is_some_and(|known| known != model)
            {
                return Err("parse_failed");
            }
            self.measurement.actual_model = Some(model.clone());
        }
        if let Some(response_id) = payload.get("responseId").and_then(Value::as_str) {
            if self
                .response_id
                .as_deref()
                .is_some_and(|known| known != response_id)
            {
                return Err("parse_failed");
            }
            self.response_id = Some(response_id.to_owned());
        }
        // 中间计数可为累计快照，仅终帧有权代表请求总量；缺失绝不补零。
        if observed.is_terminal {
            self.measurement.usage = observed.measurement.usage;
            self.is_rejected = observed.is_rejected;
        }
        Ok(observed.is_terminal)
    }

    pub(crate) fn feed(&mut self, byte_array: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
        self.feed_inner(byte_array, false)
    }

    pub(crate) fn feed_for_conversion(
        &mut self,
        byte_array: &[u8],
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        self.feed_inner(byte_array, true)
    }

    fn feed_inner(
        &mut self,
        byte_array: &[u8],
        include_terminal: bool,
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        let mut output_list = Vec::new();
        for &byte in byte_array {
            if self.after_cr {
                self.after_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if matches!(byte, b'\r' | b'\n') {
                self.after_cr = byte == b'\r';
                let line = std::mem::take(&mut self.line_byte_array);
                if line.is_empty() {
                    if self.has_data {
                        let is_terminal = self.observe_event()?;
                        self.frame_byte_array.push(b'\n');
                        let frame = std::mem::take(&mut self.frame_byte_array);
                        if is_terminal {
                            if include_terminal {
                                if self.is_rejected {
                                    return Err("upstream_rejected");
                                }
                                // 转换需要终态内容，但原生资格和计量仍等真实EOF确认。
                                output_list.push(frame.clone());
                            }
                            self.terminal_frame = Some(frame);
                        } else {
                            output_list.push(frame);
                        }
                    } else if self.event_name.is_some() {
                        return Err("parse_failed");
                    }
                    self.frame_byte_array.clear();
                    self.event_byte_array.clear();
                    self.event_name = None;
                    self.has_data = false;
                    continue;
                }
                std::str::from_utf8(&line).map_err(|_| "parse_failed")?;
                self.frame_byte_array.extend_from_slice(&line);
                self.frame_byte_array.push(b'\n');
                let (field, value) = line
                    .iter()
                    .position(|byte| *byte == b':')
                    .map_or((line.as_slice(), &[][..]), |index| {
                        (&line[..index], &line[index + 1..])
                    });
                let value = value.strip_prefix(b" ").unwrap_or(value);
                match field {
                    b"data" => {
                        if self.has_data {
                            self.event_byte_array.push(b'\n');
                        }
                        self.has_data = true;
                        self.event_byte_array.extend_from_slice(value);
                    }
                    b"event" => {
                        if self.event_name.is_some() {
                            return Err("parse_failed");
                        }
                        self.event_name = Some(
                            std::str::from_utf8(value)
                                .map_err(|_| "parse_failed")?
                                .to_owned(),
                        );
                    }
                    _ => {}
                }
            } else {
                self.line_byte_array.push(byte);
            }
            if self
                .line_byte_array
                .len()
                .saturating_add(self.frame_byte_array.len())
                >= MAX_EVENT_BYTES
            {
                return Err("body_too_large");
            }
        }
        Ok(output_list)
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        if !self.line_byte_array.is_empty()
            || !self.frame_byte_array.is_empty()
            || self.has_data
            || self.event_name.is_some()
        {
            return Err("parse_failed");
        }
        let frame = self.terminal_frame.take().ok_or("parse_failed")?;
        self.has_finished = true;
        Ok(vec![frame])
    }
}
