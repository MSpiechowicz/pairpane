;; Answers a text as many bytes long as the size of the file (the letter a), growing its memory to hold it.
(func (export "value") (param $np i32) (param $nl i32) (param $size i64) (param $hp i32) (param $hl i32) (result i32)
  (drop (memory.grow (i32.add (i32.wrap_i64 (i64.shr_u (local.get $size) (i64.const 16))) (i32.const 1))))
  (memory.fill (i32.const 4096) (i32.const 97) (i32.wrap_i64 (local.get $size)))
  (i32.store8 (i32.const 2048) (i32.const 1))
  (i32.store (i32.const 2056) (i32.const 4096))
  (i32.store (i32.const 2060) (i32.wrap_i64 (local.get $size)))
  (i32.store8 (i32.const 2064) (i32.const 0))
  (i32.const 2048))
