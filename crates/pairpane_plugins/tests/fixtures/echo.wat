;; Shows what the plugin was handed: no value when the file is empty (size 0), the head as the text when there is one,
;; else the name; the sort number is the full size.
;; The answer is written at 2048 in the layout of option<cell>: tag at 0, text at 8, sort tag at 16, sort-key tag at 24,
;; sort-key payload at 32.
(func (export "value") (param $np i32) (param $nl i32) (param $size i64) (param $hp i32) (param $hl i32) (result i32)
  (if (i64.eqz (local.get $size))
    (then (i32.store8 (i32.const 2048) (i32.const 0)) (return (i32.const 2048))))
  (i32.store8 (i32.const 2048) (i32.const 1))
  (if (i32.eqz (local.get $hl))
    (then
      (i32.store (i32.const 2056) (local.get $np))
      (i32.store (i32.const 2060) (local.get $nl)))
    (else
      (i32.store (i32.const 2056) (local.get $hp))
      (i32.store (i32.const 2060) (local.get $hl))))
  (i32.store8 (i32.const 2064) (i32.const 1))
  (i32.store8 (i32.const 2072) (i32.const 0))
  (f64.store (i32.const 2080) (f64.convert_i64_u (local.get $size)))
  (i32.const 2048))
