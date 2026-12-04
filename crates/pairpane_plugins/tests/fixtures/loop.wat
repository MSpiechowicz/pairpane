;; Never finishes.
(func (export "value") (param i32 i32 i64 i32 i32) (result i32)
  (loop $forever (br $forever))
  (i32.const 0))
