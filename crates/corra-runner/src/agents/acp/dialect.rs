use serde_json::Value;

#[derive(Default)]
pub struct Heard {
    pub pass: Vec<Value>,
    pub send: Vec<Value>,
}

impl Heard {
    pub fn pass(msg: Value) -> Heard {
        Heard {
            pass: vec![msg],
            send: vec![],
        }
    }

    pub fn send(msg: Value) -> Heard {
        Heard {
            pass: vec![],
            send: vec![msg],
        }
    }
}

pub trait Dialect: Send {
    fn say(&mut self, msg: Value) -> Vec<Value>;

    fn hear(&mut self, msg: Value) -> Heard;
}
