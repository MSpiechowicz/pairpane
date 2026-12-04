;; Grows its memory a page at a time until it is refused, then traps.
(func (export "value") (param i32 i32 i64 i32 i32) (result i32)
  (loop $more
    (if (i32.ne (memory.grow (i32.const 1)) (i32.const -1)) (then (br $more))))
  unreachable)
