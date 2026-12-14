//! A small typed boundary for the browsers' native scripting dictionaries.
//! Every operation runs on the browser queue, never inside an AppKit key event.
use objc2::rc::Retained;
use objc2_foundation::{NSAppleEventDescriptor as Desc, NSAppleEventSendOptions as Send, NSString};

pub type Value = Retained<Desc>;
type Code = &'static [u8; 4];

fn code(c: Code) -> u32 { u32::from_be_bytes(*c) }

pub fn text(s: &str) -> Value { Desc::descriptorWithString(&NSString::from_str(s)) }
pub fn number(n: i32) -> Value { Desc::descriptorWithInt32(n) }

fn object(class: Code, parent: &Desc, form: Code, key: &Desc) -> Value {
    let spec = Desc::recordDescriptor();
    spec.setDescriptor_forKeyword(&Desc::descriptorWithTypeCode(code(class)), code(b"want"));
    spec.setDescriptor_forKeyword(parent, code(b"from"));
    spec.setDescriptor_forKeyword(&Desc::descriptorWithEnumCode(code(form)), code(b"form"));
    spec.setDescriptor_forKeyword(key, code(b"seld"));
    spec.coerceToDescriptorType(code(b"obj ")).expect("object specifier")
}

pub fn by_id(class: Code, parent: &Desc, id: &Desc) -> Value {
    object(class, parent, b"ID  ", id)
}

pub fn at(class: Code, parent: &Desc, index: i32) -> Value {
    object(class, parent, b"indx", &number(index))
}

pub fn all(class: Code, parent: &Desc) -> Value {
    let ordinal = Desc::descriptorWithDescriptorType_data(code(b"abso"),
        Some(&objc2_foundation::NSData::with_bytes(&code(b"all ").to_ne_bytes()))).unwrap();
    object(class, parent, b"indx", &ordinal)
}

pub fn property(parent: &Desc, key: Code) -> Value {
    object(b"prop", parent, b"prop", &Desc::descriptorWithTypeCode(code(key)))
}

pub struct Client(Value);

impl Client {
    pub fn new(pid: i32) -> Self { Self(Desc::descriptorWithProcessIdentifier(pid)) }

    fn send(&self, kind: Code, target: &Desc, data: Option<&Desc>) -> Option<Value> {
        let event = Desc::appleEventWithEventClass_eventID_targetDescriptor_returnID_transactionID(
            code(b"core"), code(kind), Some(&self.0), -1, 0);
        event.setParamDescriptor_forKeyword(target, code(b"----"));
        if let Some(value) = data { event.setParamDescriptor_forKeyword(value, code(b"data")); }
        let reply = event.sendEventWithOptions_timeout_error(Send::WaitForReply | Send::NeverInteract, 1.5)
            .map_err(|e| debug!("browser event failed ({})", e.code())).ok()?;
        if let Some(error) = reply.paramDescriptorForKeyword(code(b"errn"))
            && error.int32Value() != 0 {
            debug!("browser reply error {}", error.int32Value());
            return None;
        }
        Some(reply)
    }

    pub fn get(&self, parent: &Desc, key: Code) -> Option<Value> {
        self.send(b"getd", &property(parent, key), None)?.paramDescriptorForKeyword(code(b"----"))
    }

    pub fn list(&self, parent: &Desc, key: Code) -> Option<Vec<Value>> {
        let reply = self.get(parent, key)?;
        if reply.descriptorType() != code(b"list") { return None; }
        (1..=reply.numberOfItems()).map(|i| reply.descriptorAtIndex(i)).collect()
    }

    pub fn set(&self, parent: &Desc, key: Code, value: &Desc) -> bool {
        self.send(b"setd", &property(parent, key), Some(value)).is_some()
    }

    pub fn close(&self, target: &Desc) -> bool {
        self.send(b"clos", target, None).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn specifiers_keep_class_container_and_selection() {
        assert_eq!(number(11).stringValue().unwrap().to_string(), "11");
        let win = by_id(b"cwin", &Desc::nullDescriptor(), &number(11));
        let tabs = all(b"bTab", &win);
        let request = property(&tabs, b"pURL");
        assert_eq!(request.descriptorType(), code(b"obj "));
        assert_eq!(request.descriptorForKeyword(code(b"seld")).unwrap().typeCodeValue(), code(b"pURL"));
        let ordinal = tabs.descriptorForKeyword(code(b"seld")).unwrap();
        assert_eq!(ordinal.descriptorType(), code(b"abso"));
        assert_eq!(ordinal.data().to_vec(), code(b"all ").to_ne_bytes());
        assert_eq!(at(b"bTab", &win, 2).descriptorForKeyword(code(b"seld")).unwrap().int32Value(), 2);
    }
}
