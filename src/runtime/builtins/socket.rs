use std::any::Any;
use std::{
    collections::HashMap,
    net::TcpStream,
    sync::{Arc, Mutex},
};

use crate::runtime::value::{GcCell, ResourceDef, ResourceKind, Value};

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        "__socket_connect" => call_connect(args),
        "__socket_read" => call_read(args),
        "__socket_write" => call_write(args),
        "__socket_close" => call_close(args),
        _ => None,
    }
}

fn call_connect(args: &[Value]) -> Option<Result<Value, String>> {
    let host = args.first()?.as_str_val()?;
    let port = args.get(1)?.as_number()? as u16;

    match TcpStream::connect((host, port)) {
        Ok(stream) => {
            let mut fields = HashMap::new();
            fields.insert(Arc::from("host"), Value::str(host));
            fields.insert(Arc::from("port"), Value::number(port as f64));
            fields.insert(Arc::from("connected"), Value::bool_(true));

            Some(Ok(Value::resource(ResourceDef {
                kind: ResourceKind::Socket,
                fields: GcCell::new(fields),
                handle: Arc::new(Mutex::new(Some(Box::new(stream) as Box<dyn Any + Send>))),
            })))
        }
        Err(_) => Some(Ok(Value::null())),
    }
}

fn call_read(args: &[Value]) -> Option<Result<Value, String>> {
    use std::io::Read;

    let res = match args.first()?.as_resource() {
        Some(r) => r,
        None => return Some(Err("__socket_read() expects a Socket resource".into())),
    };
    let size = args.get(1).and_then(|v| v.as_number()).unwrap_or(1024.0) as usize;

    let mut handle = res.handle.lock().unwrap();
    match handle.as_mut() {
        Some(any) => {
            let stream = any.downcast_mut::<TcpStream>().unwrap();
            let mut buf = vec![0u8; size];
            match stream.read(&mut buf) {
                Ok(0) => Some(Ok(Value::null())),
                Ok(n) => {
                    let s = String::from_utf8_lossy(&buf[..n]);
                    Some(Ok(Value::str(s.as_ref())))
                }
                Err(_) => Some(Ok(Value::null())),
            }
        }
        None => Some(Ok(Value::null())),
    }
}

fn call_write(args: &[Value]) -> Option<Result<Value, String>> {
    use std::io::Write;

    let res = args.first()?.as_resource()?;
    let data = args.get(1)?.as_str_val()?;

    let mut handle = res.handle.lock().unwrap();
    let stream = handle.as_mut()?.downcast_mut::<TcpStream>()?;
    let bytes = stream.write(data.as_bytes()).unwrap_or(0);

    Some(Ok(Value::number(bytes as f64)))
}

fn call_close(args: &[Value]) -> Option<Result<Value, String>> {
    let res = args.first()?.as_resource()?;
    *res.handle.lock().unwrap() = None;
    res.fields
        .lock()
        .unwrap()
        .insert(Arc::from("connected"), Value::bool_(false));
    Some(Ok(Value::null()))
}
