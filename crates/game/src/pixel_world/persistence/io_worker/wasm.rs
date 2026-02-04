//! WASM I/O worker using Web Worker and postMessage.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use bevy::math::IVec2;
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, Worker, WorkerOptions, WorkerType};

use super::{ChunkLoadData, IoCommand, IoResult};

/// WASM I/O dispatcher using a Web Worker.
pub struct WasmIoDispatcher {
  worker: Worker,
  result_queue: Rc<RefCell<VecDeque<IoResult>>>,
  ready: Rc<Cell<bool>>,
  world_seed: Rc<Cell<u64>>,
  chunk_count: Rc<Cell<usize>>,
  body_count: Rc<Cell<usize>>,
}

impl WasmIoDispatcher {
  /// Creates a new WASM I/O dispatcher with a Web Worker.
  pub fn new() -> Self {
    let result_queue = Rc::new(RefCell::new(VecDeque::new()));
    let ready = Rc::new(Cell::new(false));
    let world_seed = Rc::new(Cell::new(0u64));
    let chunk_count = Rc::new(Cell::new(0usize));
    let body_count = Rc::new(Cell::new(0usize));

    // Create Web Worker with module type for ES modules
    let options = WorkerOptions::new();
    options.set_type(WorkerType::Module);

    let worker =
      Worker::new_with_options("./worker.js", &options).expect("Failed to create Web Worker");

    // Set up message handler
    let queue_clone = Rc::clone(&result_queue);
    let onmessage = Closure::wrap(Box::new(move |event: MessageEvent| {
      if let Some(result) = parse_worker_message(&event) {
        queue_clone.borrow_mut().push_back(result);
      }
    }) as Box<dyn FnMut(MessageEvent)>);

    worker.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
    onmessage.forget(); // Keep closure alive

    // Set up error handler
    let onerror = Closure::wrap(Box::new(|event: web_sys::ErrorEvent| {
      web_sys::console::error_1(&format!("Worker error: {:?}", event.message()).into());
    }) as Box<dyn FnMut(web_sys::ErrorEvent)>);

    worker.set_onerror(Some(onerror.as_ref().unchecked_ref()));
    onerror.forget();

    // Set up beforeunload handler to flush before page close
    let worker_clone = worker.clone();
    let beforeunload = Closure::wrap(Box::new(move |_event: web_sys::Event| {
      // Send shutdown command to flush the save file
      let obj = js_sys::Object::new();
      js_sys::Reflect::set(&obj, &"type".into(), &"Shutdown".into()).unwrap();
      let _ = worker_clone.post_message(&obj);
    }) as Box<dyn FnMut(web_sys::Event)>);

    let window = web_sys::window().expect("no window");
    window
      .add_event_listener_with_callback("beforeunload", beforeunload.as_ref().unchecked_ref())
      .expect("Failed to add beforeunload listener");
    beforeunload.forget();

    Self {
      worker,
      result_queue,
      ready,
      world_seed,
      chunk_count,
      body_count,
    }
  }

  /// Sends a command to the worker.
  pub fn send(&self, cmd: IoCommand) {
    let msg = command_to_js(&cmd);
    if let Err(e) = self.worker.post_message(&msg) {
      web_sys::console::error_1(&format!("Failed to send message to worker: {:?}", e).into());
    }
  }

  /// Tries to receive a result from the worker.
  pub fn try_recv(&self) -> Option<IoResult> {
    self.result_queue.borrow_mut().pop_front()
  }

  /// Returns true if the worker is initialized.
  pub fn is_ready(&self) -> bool {
    self.ready.get()
  }

  /// Sets the ready state.
  pub fn set_ready(&self, ready: bool) {
    self.ready.set(ready);
  }

  /// Returns the world seed if set.
  pub fn world_seed(&self) -> Option<u64> {
    let seed = self.world_seed.get();
    if seed == 0 && !self.is_ready() {
      None
    } else {
      Some(seed)
    }
  }

  /// Sets the world seed.
  pub fn set_world_seed(&self, seed: u64) {
    self.world_seed.set(seed);
  }

  /// Returns the initialization counts (chunk_count, body_count).
  pub fn init_counts(&self) -> (usize, usize) {
    (self.chunk_count.get(), self.body_count.get())
  }

  /// Sets the initialization counts.
  pub fn set_init_counts(&self, chunk_count: usize, body_count: usize) {
    self.chunk_count.set(chunk_count);
    self.body_count.set(body_count);
  }
}

/// Converts an IoCommand to a JsValue for postMessage.
fn command_to_js(cmd: &IoCommand) -> JsValue {
  let obj = js_sys::Object::new();

  match cmd {
    IoCommand::Initialize { path, seed } => {
      // Extract filename from path - OPFS is a flat store, we only use the filename
      let save_name = path
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or("world.save");
      js_sys::Reflect::set(&obj, &"type".into(), &"Initialize".into()).unwrap();
      js_sys::Reflect::set(&obj, &"saveName".into(), &save_name.into()).unwrap();
      js_sys::Reflect::set(&obj, &"seed".into(), &JsValue::from_f64(*seed as f64)).unwrap();
    }
    IoCommand::LoadChunk { chunk_pos } => {
      js_sys::Reflect::set(&obj, &"type".into(), &"LoadChunk".into()).unwrap();
      js_sys::Reflect::set(
        &obj,
        &"chunkX".into(),
        &JsValue::from_f64(chunk_pos.x as f64),
      )
      .unwrap();
      js_sys::Reflect::set(
        &obj,
        &"chunkY".into(),
        &JsValue::from_f64(chunk_pos.y as f64),
      )
      .unwrap();
    }
    IoCommand::WriteChunk { chunk_pos, data } => {
      js_sys::Reflect::set(&obj, &"type".into(), &"WriteChunk".into()).unwrap();
      js_sys::Reflect::set(
        &obj,
        &"chunkX".into(),
        &JsValue::from_f64(chunk_pos.x as f64),
      )
      .unwrap();
      js_sys::Reflect::set(
        &obj,
        &"chunkY".into(),
        &JsValue::from_f64(chunk_pos.y as f64),
      )
      .unwrap();
      let arr = js_sys::Uint8Array::from(data.as_slice());
      js_sys::Reflect::set(&obj, &"data".into(), &arr).unwrap();
    }
    IoCommand::SaveBody {
      record_data,
      stable_id,
    } => {
      js_sys::Reflect::set(&obj, &"type".into(), &"SaveBody".into()).unwrap();
      js_sys::Reflect::set(
        &obj,
        &"stableId".into(),
        &JsValue::from_f64(*stable_id as f64),
      )
      .unwrap();
      let arr = js_sys::Uint8Array::from(record_data.as_slice());
      js_sys::Reflect::set(&obj, &"data".into(), &arr).unwrap();
    }
    IoCommand::RemoveBody { stable_id } => {
      js_sys::Reflect::set(&obj, &"type".into(), &"RemoveBody".into()).unwrap();
      js_sys::Reflect::set(
        &obj,
        &"stableId".into(),
        &JsValue::from_f64(*stable_id as f64),
      )
      .unwrap();
    }
    IoCommand::Flush => {
      js_sys::Reflect::set(&obj, &"type".into(), &"Flush".into()).unwrap();
    }
    IoCommand::DeleteSave => {
      js_sys::Reflect::set(&obj, &"type".into(), &"DeleteSave".into()).unwrap();
    }
    IoCommand::Shutdown => {
      js_sys::Reflect::set(&obj, &"type".into(), &"Shutdown".into()).unwrap();
    }
  }

  obj.into()
}

// ============================================================================
// JS Interop Helpers
// ============================================================================

/// Gets a numeric field from a JS object as f64.
#[inline]
fn get_f64(obj: &js_sys::Object, key: &str) -> Option<f64> {
  js_sys::Reflect::get(obj, &key.into()).ok()?.as_f64()
}

/// Gets a string field from a JS object.
#[inline]
fn get_string(obj: &js_sys::Object, key: &str) -> Option<String> {
  js_sys::Reflect::get(obj, &key.into()).ok()?.as_string()
}

/// Gets a boolean field from a JS object.
#[inline]
fn get_bool(obj: &js_sys::Object, key: &str) -> Option<bool> {
  js_sys::Reflect::get(obj, &key.into()).ok()?.as_bool()
}

/// Gets a chunk position (chunkX, chunkY) from a JS object.
#[inline]
fn get_chunk_pos(obj: &js_sys::Object) -> Option<IVec2> {
  let x = get_f64(obj, "chunkX")? as i32;
  let y = get_f64(obj, "chunkY")? as i32;
  Some(IVec2::new(x, y))
}

// ============================================================================
// Per-Message-Type Parsers
// ============================================================================

fn parse_initialized(obj: &js_sys::Object) -> Option<IoResult> {
  Some(IoResult::Initialized {
    chunk_count: get_f64(obj, "chunkCount")? as usize,
    body_count: get_f64(obj, "bodyCount")? as usize,
    world_seed: get_f64(obj, "worldSeed")? as u64,
  })
}

fn parse_chunk_loaded(obj: &js_sys::Object) -> Option<IoResult> {
  let chunk_pos = get_chunk_pos(obj)?;

  // Parse chunk data (may be null if chunk doesn't exist)
  let data_val = js_sys::Reflect::get(obj, &"data".into()).ok()?;
  let data = if data_val.is_null() || data_val.is_undefined() {
    None
  } else {
    Some(ChunkLoadData {
      storage_type: get_f64(obj, "storageType")? as u8,
      seeder_needed: get_bool(obj, "seederNeeded")?,
      data: data_val.dyn_ref::<js_sys::Uint8Array>()?.to_vec(),
    })
  };

  // Parse bodies array
  let bodies = parse_bodies_array(obj);

  Some(IoResult::ChunkLoaded {
    chunk_pos,
    data,
    bodies,
  })
}

fn parse_bodies_array(obj: &js_sys::Object) -> Vec<super::BodyLoadData> {
  let Ok(val) = js_sys::Reflect::get(obj, &"bodies".into()) else {
    return Vec::new();
  };

  if val.is_null() || val.is_undefined() {
    return Vec::new();
  }

  let Some(arr) = val.dyn_ref::<js_sys::Array>() else {
    return Vec::new();
  };

  arr
    .iter()
    .filter_map(|item| {
      let data_arr = item.dyn_ref::<js_sys::Uint8Array>()?;
      Some(super::BodyLoadData {
        record_data: data_arr.to_vec(),
      })
    })
    .collect()
}

fn parse_write_complete(obj: &js_sys::Object) -> Option<IoResult> {
  Some(IoResult::WriteComplete {
    chunk_pos: get_chunk_pos(obj)?,
  })
}

fn parse_body_complete(obj: &js_sys::Object, is_save: bool) -> Option<IoResult> {
  let stable_id = get_f64(obj, "stableId")? as u64;
  Some(if is_save {
    IoResult::BodySaveComplete { stable_id }
  } else {
    IoResult::BodyRemoveComplete { stable_id }
  })
}

fn parse_error(obj: &js_sys::Object) -> Option<IoResult> {
  Some(IoResult::Error {
    message: get_string(obj, "message")?,
  })
}

// ============================================================================
// Main Parser
// ============================================================================

/// Parses a worker message into an IoResult.
fn parse_worker_message(event: &MessageEvent) -> Option<IoResult> {
  let data = event.data();
  let obj = data.dyn_ref::<js_sys::Object>()?;
  let type_str = get_string(obj, "type")?;

  match type_str.as_str() {
    "Initialized" => parse_initialized(obj),
    "ChunkLoaded" => parse_chunk_loaded(obj),
    "WriteComplete" => parse_write_complete(obj),
    "BodySaveComplete" => parse_body_complete(obj, true),
    "BodyRemoveComplete" => parse_body_complete(obj, false),
    "FlushComplete" => Some(IoResult::FlushComplete),
    "DeleteComplete" => Some(IoResult::DeleteComplete),
    "Error" => parse_error(obj),
    _ => None,
  }
}

// WASM is single-threaded, but we need the trait bounds
unsafe impl Send for WasmIoDispatcher {}
unsafe impl Sync for WasmIoDispatcher {}
