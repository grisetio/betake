use crate::encode::EncodeError;
use crate::framing::encode_frame;
use crate::value::Object;

pub trait Message {
    fn to_object(&self) -> Object;

    fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        encode_frame(&self.to_object())
    }
}
