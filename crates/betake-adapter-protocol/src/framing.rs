use alloc::collections::BTreeSet;
use alloc::format;
use alloc::vec::Vec;

use betake_protocol::{MAX_FRAME_BYTES, Object, Value, decode_payload, encode_frame};
use bytes::{Buf, Bytes, BytesMut};

use crate::error::{EncodeError, Violation, invalid};
use crate::ids::{FrameLimit, MessageLimit};
use crate::wire::AttachmentsOut;

pub(crate) const ATTACHMENTS: &str = "attachments";
const PREFIX_BYTES: usize = 4;
pub const MAX_MESSAGE_BYTES: usize = 4 * MAX_FRAME_BYTES;

#[derive(Debug, Clone, PartialEq)]
pub struct RawMessage {
    pub(crate) object: Object,
    pub(crate) attachments: Vec<Bytes>,
}

impl RawMessage {
    pub fn object(&self) -> &Object {
        &self.object
    }

    pub fn attachments(&self) -> &[Bytes] {
        &self.attachments
    }
}

#[derive(Debug)]
struct Gathering {
    object: Object,
    expected: usize,
    attachments: Vec<Bytes>,
}

#[derive(Debug, Default)]
pub struct FrameReader {
    limit: FrameLimit,
    message_limit: MessageLimit,
    held: usize,
    buffer: BytesMut,
    gathering: Option<Gathering>,
    violation: Option<Violation>,
}

impl FrameReader {
    pub fn new(limit: FrameLimit, message_limit: MessageLimit) -> Self {
        Self {
            limit,
            message_limit,
            ..Self::default()
        }
    }

    pub fn buffer_mut(&mut self) -> &mut BytesMut {
        &mut self.buffer
    }

    pub fn extend(&mut self, data: &[u8]) {
        self.buffer.extend_from_slice(data);
    }

    pub fn is_idle(&self) -> bool {
        self.gathering.is_none() && self.buffer.is_empty()
    }

    fn frame(&mut self) -> Result<Option<Bytes>, Violation> {
        let Some(prefix) = self.buffer.first_chunk::<PREFIX_BYTES>() else {
            return Ok(None);
        };
        let declared = u32::from_be_bytes(*prefix);
        let length = usize::try_from(declared)
            .ok()
            .filter(|length| *length <= self.limit.get())
            .ok_or(betake_protocol::Violation::FrameTooLarge {
                declared: u64::from(declared),
                limit: self.limit.get(),
            })?;
        if self.held.saturating_add(length) > self.message_limit.get() {
            return Err(Violation::MessageTooLarge {
                declared: length,
                held: self.held,
                limit: self.message_limit.get(),
            });
        }
        if self.buffer.len() < PREFIX_BYTES + length {
            return Ok(None);
        }
        self.held += length;
        self.buffer.advance(PREFIX_BYTES);
        Ok(Some(self.buffer.split_to(length).freeze()))
    }

    pub fn next_message(&mut self) -> Result<Option<RawMessage>, Violation> {
        if let Some(violation) = &self.violation {
            return Err(violation.clone());
        }
        self.read().inspect_err(|violation| {
            self.buffer.clear();
            self.gathering = None;
            self.held = 0;
            self.violation = Some(violation.clone());
        })
    }

    fn read(&mut self) -> Result<Option<RawMessage>, Violation> {
        while let Some(frame) = self.frame()? {
            let Some(gathering) = &mut self.gathering else {
                let object = decode_payload(&frame)?;
                let expected = attachment_count(&object)?;
                if expected == 0 {
                    self.held = 0;
                    return Ok(Some(RawMessage {
                        object,
                        attachments: Vec::new(),
                    }));
                }
                check_references(&object, expected)?;
                self.gathering = Some(Gathering {
                    object,
                    expected,
                    attachments: Vec::new(),
                });
                continue;
            };
            gathering.attachments.push(frame);
            if gathering.attachments.len() == gathering.expected {
                self.held = 0;
                return Ok(self.gathering.take().map(|done| RawMessage {
                    object: done.object,
                    attachments: done.attachments,
                }));
            }
        }
        Ok(None)
    }
}

fn attachment_count(object: &Object) -> Result<usize, Violation> {
    match object.get(ATTACHMENTS) {
        None => Ok(0),
        Some(Value::Integer(count)) => count
            .as_i64()
            .filter(|count| *count >= 1)
            .and_then(|count| usize::try_from(count).ok())
            .ok_or(Violation::InvalidAttachments),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_),
        ) => Err(Violation::InvalidAttachments),
    }
}

fn check_references(object: &Object, count: usize) -> Result<(), Violation> {
    let mut referenced = BTreeSet::new();
    let mut stack: Vec<&Value> = object
        .iter()
        .filter(|(key, _)| key.to_utf8().as_deref() != Some(ATTACHMENTS))
        .map(|(_, value)| value)
        .collect();
    while referenced.len() < count {
        let Some(value) = stack.pop() else { break };
        match value {
            Value::Integer(integer) => {
                if let Some(index) = integer
                    .as_i64()
                    .and_then(|index| usize::try_from(index).ok())
                    .filter(|index| *index < count)
                {
                    referenced.insert(index);
                }
            }
            Value::Array(items) => stack.extend(items),
            Value::Object(object) => stack.extend(object.iter().map(|(_, value)| value)),
            Value::Null | Value::Bool(_) | Value::Float(_) | Value::String(_) => {}
        }
    }
    if referenced.len() < count {
        return Err(invalid(format!(
            "the message references {} of its {count} attachments",
            referenced.len()
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    head: Vec<u8>,
    attachments: Vec<([u8; PREFIX_BYTES], Bytes)>,
}

impl Encoded {
    pub(crate) fn new(
        mut object: Object,
        attachments: AttachmentsOut,
    ) -> Result<Self, EncodeError> {
        let attachments = attachments.into_inner();
        if !attachments.is_empty() {
            object.insert(
                ATTACHMENTS,
                Value::Integer(i64::try_from(attachments.len()).unwrap_or(i64::MAX).into()),
            );
        }
        let head = encode_frame(&object)?;
        let attachments = attachments
            .into_iter()
            .map(|payload| {
                let too_large = EncodeError::AttachmentTooLarge {
                    bytes: payload.len(),
                    limit: MAX_FRAME_BYTES,
                };
                if payload.len() > MAX_FRAME_BYTES {
                    return Err(too_large);
                }
                let length = u32::try_from(payload.len()).map_err(|_| too_large)?;
                Ok((length.to_be_bytes(), payload))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let bytes = attachments
            .iter()
            .fold(head.len() - PREFIX_BYTES, |total, (_, payload)| {
                total.saturating_add(payload.len())
            });
        if bytes > MAX_MESSAGE_BYTES {
            return Err(EncodeError::MessageTooLarge {
                bytes,
                limit: MAX_MESSAGE_BYTES,
            });
        }
        Ok(Self { head, attachments })
    }

    pub fn chunks(&self) -> impl Iterator<Item = &[u8]> {
        core::iter::once(self.head.as_slice()).chain(
            self.attachments
                .iter()
                .flat_map(|(prefix, payload)| [prefix.as_slice(), payload.as_ref()]),
        )
    }

    pub fn len(&self) -> usize {
        self.chunks().map(<[u8]>::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len());
        self.chunks().for_each(|chunk| out.extend_from_slice(chunk));
        out
    }
}
