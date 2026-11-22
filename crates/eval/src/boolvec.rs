//! C: bool vectors — `make-bool-vector` and `bool-vector` (src/alloc.c),
//! `bool-vector-p` and the `bool-vector-*` operations (src/data.c).

use lisp_core::*;

use crate::interp::{EvalResult, Interp, Unwind};

impl Interp {
    /// C: `CHECK_BOOL_VECTOR`.
    pub fn check_bool_vector(&mut self, x: LispObject) -> Result<(), Unwind> {
        if self.heap.is_bool_vector(x) {
            Ok(())
        } else {
            Err(self.wrong_type_argument(Qbool_vector_p, x))
        }
    }

    fn bool_vector_size(&self, x: LispObject) -> usize {
        self.heap.bool_vector(x).expect("bool vector").size
    }

    /// C: `wrong_length_argument`, src/data.c.
    fn wrong_length_argument(&mut self, a1: LispObject, a2: LispObject, a3: LispObject) -> Unwind {
        let size1 = LispObject::from_fixnum(self.bool_vector_size(a1) as i64);
        let size2 = LispObject::from_fixnum(self.bool_vector_size(a2) as i64);
        if a3.is_nil() {
            self.xsignal2(Qwrong_length_argument, size1, size2)
        } else {
            let size3 = LispObject::from_fixnum(self.bool_vector_size(a3) as i64);
            self.xsignal3(Qwrong_length_argument, size1, size2, size3)
        }
    }

    /// C: `bool_vector_binop_driver`.
    fn bool_vector_binop_driver(
        &mut self,
        a: LispObject,
        b: LispObject,
        dest: LispObject,
        op: BoolVectorOp,
    ) -> EvalResult {
        self.check_bool_vector(a)?;
        self.check_bool_vector(b)?;
        let nr_bits = self.bool_vector_size(a);
        if self.bool_vector_size(b) != nr_bits {
            return Err(self.wrong_length_argument(a, b, dest));
        }
        let (av, bv) = (
            self.heap.bool_vector(a).unwrap().clone(),
            self.heap.bool_vector(b).unwrap().clone(),
        );
        if op == BoolVectorOp::Subsetp {
            // C: the subsetp case of the DEST switch (DEST is B there).
            return Ok(if BoolVector::subsetp(&av, &bv) {
                Qt
            } else {
                Qnil
            });
        }
        let bits = BoolVector::binop(&av, &bv, op);
        if dest.is_nil() {
            let result = BoolVector {
                size: nr_bits,
                data: bits,
            };
            return Ok(self.heap.make_bool_vector(result));
        }
        self.check_bool_vector(dest)?;
        if self.bool_vector_size(dest) != nr_bits {
            return Err(self.wrong_length_argument(a, b, dest));
        }
        // C: return nil if DEST already holds the result, else store it.
        let dv = self.heap.bool_vector_mut(dest).unwrap();
        if dv.data == bits {
            return Ok(Qnil);
        }
        dv.data = bits;
        Ok(dest)
    }
}

crate::defsubr! {
    /// C: `Fmake_bool_vector`.
    S_MAKE_BOOL_VECTOR = "make-bool-vector", min 2;
    fn f_make_bool_vector(it, arg0, init) -> EvalResult {
        let length = it.check_fixnat(arg0)?;
        let mut bv = BoolVector::new(length as usize);
        bv.fill(!init.is_nil());
        Ok(it.heap.make_bool_vector(bv))
    }
}

crate::defsubr! {
    /// C: `Fbool_vector`.
    S_BOOL_VECTOR = "bool-vector", min 0;
    fn f_bool_vector(it, &rest a) -> EvalResult {
        let mut bv = BoolVector::new(a.len());
        for (i, &x) in a.iter().enumerate() {
            bv.set(i, !x.is_nil());
        }
        Ok(it.heap.make_bool_vector(bv))
    }
}

crate::defsubr! {
    /// C: `Fbool_vector_p`.
    S_BOOL_VECTOR_P = "bool-vector-p", min 1;
    fn f_bool_vector_p(it, object) -> EvalResult {
        Ok(if it.heap.is_bool_vector(object) {
            Qt
        } else {
            Qnil
        })
    }
}

crate::defsubr! {
    S_BOOL_VECTOR_EXCLUSIVE_OR = "bool-vector-exclusive-or", min 2;
    fn f_bool_vector_exclusive_or(it, arg0, b, c) -> EvalResult {
        it.bool_vector_binop_driver(arg0, b, c, BoolVectorOp::ExclusiveOr)
    }
}
crate::defsubr! {
    S_BOOL_VECTOR_UNION = "bool-vector-union", min 2;
    fn f_bool_vector_union(it, arg0, b, c) -> EvalResult {
        it.bool_vector_binop_driver(arg0, b, c, BoolVectorOp::Union)
    }
}
crate::defsubr! {
    S_BOOL_VECTOR_INTERSECTION = "bool-vector-intersection", min 2;
    fn f_bool_vector_intersection(it, arg0, b, c) -> EvalResult {
        it.bool_vector_binop_driver(arg0, b, c, BoolVectorOp::Intersection)
    }
}
crate::defsubr! {
    S_BOOL_VECTOR_SET_DIFFERENCE = "bool-vector-set-difference", min 2;
    fn f_bool_vector_set_difference(it, arg0, b, c) -> EvalResult {
        it.bool_vector_binop_driver(arg0, b, c, BoolVectorOp::SetDifference)
    }
}
crate::defsubr! {
    /// C: `Fbool_vector_subsetp` — `bool_vector_binop_driver (a, b, b, subsetp)`.
    S_BOOL_VECTOR_SUBSETP = "bool-vector-subsetp", min 2;
    fn f_bool_vector_subsetp(it, arg0, b) -> EvalResult {
        it.bool_vector_binop_driver(arg0, b, b, BoolVectorOp::Subsetp)
    }
}

crate::defsubr! {
    /// C: `Fbool_vector_not`.
    S_BOOL_VECTOR_NOT = "bool-vector-not", min 1;
    fn f_bool_vector_not(it, av, b) -> EvalResult {
        it.check_bool_vector(av)?;
        let nr_bits = it.bool_vector_size(av);
        let bits = BoolVector::not_bits(it.heap.bool_vector(av).unwrap());
        if b.is_nil() {
            return Ok(it.heap.make_bool_vector(BoolVector {
                size: nr_bits,
                data: bits,
            }));
        }
        it.check_bool_vector(b)?;
        if it.bool_vector_size(b) != nr_bits {
            return Err(it.wrong_length_argument(av, b, Qnil));
        }
        it.heap.bool_vector_mut(b).unwrap().data = bits;
        Ok(b)
    }
}

crate::defsubr! {
    /// C: `Fbool_vector_count_population`.
    S_BOOL_VECTOR_COUNT_POPULATION = "bool-vector-count-population", min 1;
    fn f_bool_vector_count_population(it, arg0) -> EvalResult {
        it.check_bool_vector(arg0)?;
        let n = it.heap.bool_vector(arg0).unwrap().count_population();
        Ok(LispObject::from_fixnum(n as i64))
    }
}

crate::defsubr! {
    /// C: `Fbool_vector_count_consecutive`.
    S_BOOL_VECTOR_COUNT_CONSECUTIVE = "bool-vector-count-consecutive", min 3;
    fn f_bool_vector_count_consecutive(it, av, b, i) -> EvalResult {
        it.check_bool_vector(av)?;
        let idx = it.check_fixnat(i)?;
        let nr_bits = it.bool_vector_size(av);
        // Allow one past the end for convenience.
        if idx as usize > nr_bits {
            return Err(it.args_out_of_range(av, i));
        }
        let n = it
            .heap
            .bool_vector(av)
            .unwrap()
            .count_consecutive(!b.is_nil(), idx as usize);
        Ok(LispObject::from_fixnum(n as i64))
    }
}

/// C: the bool-vector DEFUNs of `syms_of_alloc` and `syms_of_data`.
pub fn syms_of_boolvec(it: &mut Interp) {
    it.register_subrs(&[
        S_MAKE_BOOL_VECTOR,
        S_BOOL_VECTOR,
        S_BOOL_VECTOR_P,
        S_BOOL_VECTOR_EXCLUSIVE_OR,
        S_BOOL_VECTOR_UNION,
        S_BOOL_VECTOR_INTERSECTION,
        S_BOOL_VECTOR_SET_DIFFERENCE,
        S_BOOL_VECTOR_NOT,
        S_BOOL_VECTOR_SUBSETP,
        S_BOOL_VECTOR_COUNT_CONSECUTIVE,
        S_BOOL_VECTOR_COUNT_POPULATION,
    ]);
}
