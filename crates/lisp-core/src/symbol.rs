//! C: `struct Lisp_Symbol`, src/lisp.h; builtin symbols (`lispsym`).

use crate::object::{LispObject, SymbolIdx};

/// C: `enum symbol_interned`, src/lisp.h.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Interned {
    /// C: `SYMBOL_UNINTERNED`.
    #[default]
    Uninterned,
    /// C: `SYMBOL_INTERNED`.
    Interned,
    /// C: `SYMBOL_INTERNED_IN_INITIAL_OBARRAY`.
    InternedInInitialObarray,
}

/// C: `enum symbol_trapped_write`, src/lisp.h.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TrappedWrite {
    /// C: `SYMBOL_UNTRAPPED_WRITE`.
    #[default]
    Untrapped,
    /// C: `SYMBOL_NOWRITE` — constants like `nil`, `t`, keywords.
    NoWrite,
    /// C: `SYMBOL_TRAPPED_WRITE` — variable watchers are notified.
    Trapped,
}

/// C: the forwarding kinds of `union Lisp_Fwd` (`Lisp_Fwd_Int`,
/// `Lisp_Fwd_Bool`, `Lisp_Fwd_Obj`), src/lisp.h.
///
/// C forwards such a variable to a C global. We keep the value in the
/// symbol's own `value` cell (there is no C global to forward to) but
/// preserve the *observable* forwarding semantics in `set_internal`:
/// an `Int` variable only accepts integers (`wrong-type-argument
/// integerp`), a `Bool` variable stores `t` for any non-nil value, and
/// `boundp` is always true. Buffer-local (`Lisp_Fwd_Buffer_Obj`) and
/// kboard forwarding arrive with Phases 3 and 5.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fwd {
    /// C: `DEFVAR_INT`.
    Int,
    /// C: `DEFVAR_BOOL`.
    Bool,
    /// C: `DEFVAR_LISP`.
    Lisp,
    /// C: `DEFVAR_PER_BUFFER` (`struct Lisp_Buffer_Objfwd`) — the value
    /// lives in a slot of the current buffer; `predicate` is the type
    /// predicate checked on assignment (nil for none).
    BufferObj {
        slot: crate::buffer::BufferSlot,
        predicate: LispObject,
    },
}

/// Index of a [`Blv`] in the heap's buffer-local-value table.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct BlvIdx(pub u32);

/// C: `struct Lisp_Buffer_Local_Value`, src/lisp.h — the state of a
/// buffer-local variable: which buffer's binding is loaded and the cons
/// cells holding the default and the loaded value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blv {
    /// C: `local_if_set` — merely setting the variable creates a local
    /// binding for the current buffer (`make-variable-buffer-local`).
    pub local_if_set: bool,
    /// C: `found` — the binding now loaded was found in `where`'s alist
    /// (equivalently `defcell != valcell`).
    pub found: bool,
    /// C: `fwd` — a forwarding to the C variable the value is mirrored
    /// into (a `DEFVAR_LISP`/`INT`/`BOOL` made buffer-local); never
    /// `BufferObj`.
    pub fwd: Option<Fwd>,
    /// C: `where` — the buffer whose binding is loaded; `None` when the
    /// default binding is loaded.
    pub where_: Option<LispObject>,
    /// C: `defcell` — `(SYMBOL . DEFAULT-VALUE)`.
    pub defcell: LispObject,
    /// C: `valcell` — the cons from `where`'s `local_var_alist`, or
    /// `defcell` when the default binding is loaded.
    pub valcell: LispObject,
}

/// C: `enum symbol_redirect`, src/lisp.h — how to find a symbol's value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Redirect {
    /// C: `SYMBOL_PLAINVAL` — the value is in [`Symbol::value`].
    #[default]
    PlainVal,
    /// C: `SYMBOL_VARALIAS` — the value is really in the alias symbol.
    VarAlias(LispObject),
    /// C: `SYMBOL_LOCALIZED` — a buffer-local variable whose `struct
    /// Lisp_Buffer_Local_Value` is [`Heap::blv`] at this index.
    Localized(BlvIdx),
    /// C: `SYMBOL_FORWARDED` — a built-in variable; see [`Fwd`].
    Forwarded(Fwd),
}

/// C: `struct Lisp_Symbol`, src/lisp.h.
///
/// The C `gcmarkbit` lives in the side bitset of the symbol arena, and
/// `pinned` (purespace) is not modeled — purespace is not ported.
#[derive(Clone, Debug, Default)]
pub struct Symbol {
    /// C: `u.s.name` — always a Lisp string.
    pub name: LispObject,
    /// C: `u.s.val.value` with `redirect == SYMBOL_PLAINVAL`;
    /// `Qunbound` when void. Also the storage for `Forwarded` variables
    /// (see [`Fwd`]).
    pub value: LispObject,
    /// C: `u.s.redirect` plus the matching member of `u.s.val`.
    pub redirect: Redirect,
    /// C: `u.s.function` — `Qnil` when not fboundp.
    pub function: LispObject,
    /// C: `u.s.plist`.
    pub plist: LispObject,
    /// C: `u.s.next` — next symbol in the obarray bucket chain.
    /// `unintern` deliberately leaves this stale, exactly like C (the GC
    /// marks straight through it, so a live uninterned symbol keeps its
    /// former chain successors alive — observable C behavior we preserve).
    pub(crate) next: Option<SymbolIdx>,
    /// C: `u.s.interned` (2-bit field).
    pub interned: Interned,
    /// C: `u.s.trapped_write` (2-bit field).
    pub trapped_write: TrappedWrite,
    /// C: `u.s.declared_special` — set by `defvar` etc.; already set for
    /// keywords, `nil`, and `t`, matching `intern_sym` and
    /// `init_obarray_once`.
    pub declared_special: bool,
}

/// Builtin symbols. C: the static `lispsym` array, whose entries are
/// created by `define_symbol` calls in `init_obarray_once` (src/lread.c)
/// from `DEFSYM` declarations collected into globals.h.
///
/// Index 0 **must** be `nil` so that `Qnil` is the all-zero word, as in C.
/// Indices are assigned by declaration order through the `Builtin`
/// enum. New builtins are appended as later phases need them; C's exact
/// `lispsym` ordering (observable only through `mapatoms` iteration
/// order against a full Emacs) is not reproducible until far more of the
/// core exists, and is documented as a known divergence in PROGRESS.md.
macro_rules! builtin_symbols {
    ($(($variant:ident, $rust_name:ident, $name:literal)),* $(,)?) => {
        #[allow(non_camel_case_types, dead_code)]
        #[repr(u32)]
        enum Builtin { $($variant),* }

        $(
            /// C: src/lisp.h DEFSYM.
            #[allow(non_upper_case_globals, reason = "match C's Qname spelling for greppability against the reference tree")]
            pub const $rust_name: LispObject =
                LispObject::from_symbol_index(SymbolIdx(Builtin::$variant as u32));
        )*

        /// Names in arena order; `Heap::new` interns these via the
        /// `define_symbol` path.
        pub(crate) const BUILTIN_SYMBOL_NAMES: &[&str] = &[$($name),*];
    };
}

builtin_symbols! {
    (nil, Qnil, "nil"),
    (t, Qt, "t"),
    (unbound, Qunbound, "unbound"),
    // Reader/printer symbols (C: DEFSYMs in syms_of_lread / syms_of_print).
    (quote, Qquote, "quote"),
    (function, Qfunction, "function"),
    (backquote, Qbackquote, "`"),
    (comma, Qcomma, ","),
    (comma_at, Qcomma_at, ",@"),
    // --- Phase 2: syms_of_eval (src/eval.c) ---
    (setq, Qsetq, "setq"),
    (inhibit_quit, Qinhibit_quit, "inhibit-quit"),
    (autoload, Qautoload, "autoload"),
    (inhibit_debugger, Qinhibit_debugger, "inhibit-debugger"),
    (macro_, Qmacro, "macro"),
    (exit, Qexit, "exit"),
    (interactive, Qinteractive, "interactive"),
    (commandp, Qcommandp, "commandp"),
    (and_rest, Qand_rest, "&rest"),
    (and_optional, Qand_optional, "&optional"),
    (Cdocumentation, QCdocumentation, ":documentation"),
    (debug, Qdebug, "debug"),
    (debug_early, Qdebug_early, "debug-early"),
    (debugger_may_continue, Qdebugger_may_continue, "debugger-may-continue"),
    (display_warning, Qdisplay_warning, "display-warning"),
    (losing_value, Qlosing_value, "losing-value"),
    (debugger, Qdebugger, "debugger"),
    (internal_when_entered_debugger, Qinternal_when_entered_debugger, "internal-when-entered-debugger"),
    (internal_interpreter_environment, Qinternal_interpreter_environment, "internal-interpreter-environment"),
    (defvaralias, Qdefvaralias, "defvaralias"),
    (Csuccess, QCsuccess, ":success"),
    (Cdebug_on_exit, QCdebug_on_exit, ":debug-on-exit"),
    (functionp, Qfunctionp, "functionp"),
    (lexical_binding, Qlexical_binding, "lexical-binding"),
    (macroexp__dynvars, Qmacroexp__dynvars, "macroexp--dynvars"),
    (variable_documentation, Qvariable_documentation, "variable-documentation"),
    (function_documentation, Qfunction_documentation, "function-documentation"),
    (risky_local_variable, Qrisky_local_variable, "risky-local-variable"),
    (run_hooks, Qrun_hooks, "run-hooks"),
    (lambda, Qlambda, "lambda"),
    (closure, Qclosure, "closure"),
    // --- Phase 2: syms_of_data (src/data.c) ---
    (error_conditions, Qerror_conditions, "error-conditions"),
    (error_message, Qerror_message, "error-message"),
    (top_level, Qtop_level, "top-level"),
    (error, Qerror, "error"),
    (user_error, Quser_error, "user-error"),
    (quit, Qquit, "quit"),
    (minibuffer_quit, Qminibuffer_quit, "minibuffer-quit"),
    (wrong_length_argument, Qwrong_length_argument, "wrong-length-argument"),
    (wrong_type_argument, Qwrong_type_argument, "wrong-type-argument"),
    (type_mismatch, Qtype_mismatch, "type-mismatch"),
    (args_out_of_range, Qargs_out_of_range, "args-out-of-range"),
    (void_function, Qvoid_function, "void-function"),
    (cyclic_function_indirection, Qcyclic_function_indirection, "cyclic-function-indirection"),
    (cyclic_variable_indirection, Qcyclic_variable_indirection, "cyclic-variable-indirection"),
    (void_variable, Qvoid_variable, "void-variable"),
    (setting_constant, Qsetting_constant, "setting-constant"),
    (trapping_constant, Qtrapping_constant, "trapping-constant"),
    (invalid_read_syntax, Qinvalid_read_syntax, "invalid-read-syntax"),
    (invalid_function, Qinvalid_function, "invalid-function"),
    (wrong_number_of_arguments, Qwrong_number_of_arguments, "wrong-number-of-arguments"),
    (no_catch, Qno_catch, "no-catch"),
    (end_of_file, Qend_of_file, "end-of-file"),
    (arith_error, Qarith_error, "arith-error"),
    (beginning_of_buffer, Qbeginning_of_buffer, "beginning-of-buffer"),
    (end_of_buffer, Qend_of_buffer, "end-of-buffer"),
    (buffer_read_only, Qbuffer_read_only, "buffer-read-only"),
    (text_read_only, Qtext_read_only, "text-read-only"),
    (mark_inactive, Qmark_inactive, "mark-inactive"),
    (inhibited_interaction, Qinhibited_interaction, "inhibited-interaction"),
    (recursion_error, Qrecursion_error, "recursion-error"),
    (excessive_variable_binding, Qexcessive_variable_binding, "excessive-variable-binding"),
    (excessive_lisp_nesting, Qexcessive_lisp_nesting, "excessive-lisp-nesting"),
    (circular_list, Qcircular_list, "circular-list"),
    (range_error, Qrange_error, "range-error"),
    (domain_error, Qdomain_error, "domain-error"),
    (singularity_error, Qsingularity_error, "singularity-error"),
    (overflow_error, Qoverflow_error, "overflow-error"),
    (underflow_error, Qunderflow_error, "underflow-error"),
    (listp, Qlistp, "listp"),
    (consp, Qconsp, "consp"),
    (bare_symbol_p, Qbare_symbol_p, "bare-symbol-p"),
    (symbol_with_pos_p, Qsymbol_with_pos_p, "symbol-with-pos-p"),
    (symbolp, Qsymbolp, "symbolp"),
    (fixnump, Qfixnump, "fixnump"),
    (integerp, Qintegerp, "integerp"),
    (booleanp, Qbooleanp, "booleanp"),
    (natnump, Qnatnump, "natnump"),
    (wholenump, Qwholenump, "wholenump"),
    (stringp, Qstringp, "stringp"),
    (arrayp, Qarrayp, "arrayp"),
    (sequencep, Qsequencep, "sequencep"),
    (bufferp, Qbufferp, "bufferp"),
    (vectorp, Qvectorp, "vectorp"),
    (recordp, Qrecordp, "recordp"),
    (bool_vector_p, Qbool_vector_p, "bool-vector-p"),
    (char_or_string_p, Qchar_or_string_p, "char-or-string-p"),
    (markerp, Qmarkerp, "markerp"),
    (user_ptrp, Quser_ptrp, "user-ptrp"),
    (buffer_or_string_p, Qbuffer_or_string_p, "buffer-or-string-p"),
    (integer_or_marker_p, Qinteger_or_marker_p, "integer-or-marker-p"),
    (fboundp, Qfboundp, "fboundp"),
    (floatp, Qfloatp, "floatp"),
    (numberp, Qnumberp, "numberp"),
    (number_or_marker_p, Qnumber_or_marker_p, "number-or-marker-p"),
    (char_table_p, Qchar_table_p, "char-table-p"),
    (vector_or_char_table_p, Qvector_or_char_table_p, "vector-or-char-table-p"),
    (fixnum_or_symbol_with_pos_p, Qfixnum_or_symbol_with_pos_p, "fixnum-or-symbol-with-pos-p"),
    (oclosure_interactive_form, Qoclosure_interactive_form, "oclosure-interactive-form"),
    (subrp, Qsubrp, "subrp"),
    (unevalled, Qunevalled, "unevalled"),
    (many, Qmany, "many"),
    (car, Qcar, "car"),
    (cdr, Qcdr, "cdr"),
    (nth, Qnth, "nth"),
    (elt, Qelt, "elt"),
    (setcar, Qsetcar, "setcar"),
    (setcdr, Qsetcdr, "setcdr"),
    (aref, Qaref, "aref"),
    (aset, Qaset, "aset"),
    (boolean, Qboolean, "boolean"),
    (integer, Qinteger, "integer"),
    (bignum, Qbignum, "bignum"),
    (symbol, Qsymbol, "symbol"),
    (string, Qstring, "string"),
    (cons, Qcons, "cons"),
    (marker, Qmarker, "marker"),
    (symbol_with_pos, Qsymbol_with_pos, "symbol-with-pos"),
    (overlay, Qoverlay, "overlay"),
    (finalizer, Qfinalizer, "finalizer"),
    (module_function, Qmodule_function, "module-function"),
    (native_comp_unit, Qnative_comp_unit, "native-comp-unit"),
    (user_ptr, Quser_ptr, "user-ptr"),
    (float, Qfloat, "float"),
    (window_configuration, Qwindow_configuration, "window-configuration"),
    (process, Qprocess, "process"),
    (window, Qwindow, "window"),
    (subr, Qsubr, "subr"),
    (special_form, Qspecial_form, "special-form"),
    (primitive_function, Qprimitive_function, "primitive-function"),
    (subr_native_elisp, Qsubr_native_elisp, "subr-native-elisp"),
    (native_comp_function, Qnative_comp_function, "native-comp-function"),
    (byte_code_function, Qbyte_code_function, "byte-code-function"),
    (interpreted_function, Qinterpreted_function, "interpreted-function"),
    (buffer, Qbuffer, "buffer"),
    (frame, Qframe, "frame"),
    (vector, Qvector, "vector"),
    (record, Qrecord, "record"),
    (char_table, Qchar_table, "char-table"),
    (sub_char_table, Qsub_char_table, "sub-char-table"),
    (bool_vector, Qbool_vector, "bool-vector"),
    (hash_table, Qhash_table, "hash-table"),
    (thread, Qthread, "thread"),
    (mutex, Qmutex, "mutex"),
    (condition_variable, Qcondition_variable, "condition-variable"),
    (font_spec, Qfont_spec, "font-spec"),
    (font_entity, Qfont_entity, "font-entity"),
    (font_object, Qfont_object, "font-object"),
    (terminal, Qterminal, "terminal"),
    (xwidget, Qxwidget, "xwidget"),
    (xwidget_view, Qxwidget_view, "xwidget-view"),
    (treesit_parser, Qtreesit_parser, "treesit-parser"),
    (treesit_node, Qtreesit_node, "treesit-node"),
    (treesit_compiled_query, Qtreesit_compiled_query, "treesit-compiled-query"),
    (obarray, Qobarray, "obarray"),
    (defun, Qdefun, "defun"),
    (interactive_form, Qinteractive_form, "interactive-form"),
    (defalias_fset_function, Qdefalias_fset_function, "defalias-fset-function"),
    (function_history, Qfunction_history, "function-history"),
    (byte_code_function_p, Qbyte_code_function_p, "byte-code-function-p"),
    (symbols_with_pos_enabled, Qsymbols_with_pos_enabled, "symbols-with-pos-enabled"),
    (watchers, Qwatchers, "watchers"),
    (makunbound, Qmakunbound, "makunbound"),
    (unlet, Qunlet, "unlet"),
    (set, Qset, "set"),
    (set_default, Qset_default, "set-default"),
    (command_modes, Qcommand_modes, "command-modes"),
    (null, Qnull, "null"),
    (fixnum, Qfixnum, "fixnum"),
    (let_, Qlet, "let"),
    (characterp, Qcharacterp, "characterp"),
    // --- Phase 2: syms_of_fns (src/fns.c) ---
    (plistp, Qplistp, "plistp"),
    (features, Qfeatures, "features"),
    (provide, Qprovide, "provide"),
    (require, Qrequire, "require"),
    (subfeatures, Qsubfeatures, "subfeatures"),
    (funcall, Qfuncall, "funcall"),
    (Ctest, QCtest, ":test"),
    (Csize, QCsize, ":size"),
    (Cweakness, QCweakness, ":weakness"),
    (Cpurecopy, QCpurecopy, ":purecopy"),
    (test, Qtest, "test"),
    (size, Qsize, "size"),
    (weakness, Qweakness, "weakness"),
    (purecopy, Qpurecopy, "purecopy"),
    (data, Qdata, "data"),
    (eq, Qeq, "eq"),
    (eql, Qeql, "eql"),
    (equal, Qequal, "equal"),
    (key, Qkey, "key"),
    (value, Qvalue, "value"),
    (key_or_value, Qkey_or_value, "key-or-value"),
    (key_and_value, Qkey_and_value, "key-and-value"),
    (hash_table_test, Qhash_table_test, "hash-table-test"),
    (string_lessp, Qstring_lessp, "string-lessp"),
    (hash_table_p, Qhash_table_p, "hash-table-p"),
    (overriding_plist_environment, Qoverriding_plist_environment, "overriding-plist-environment"),
    // --- Phase 2: syms_of_alloc / syms_of_print / syms_of_lread ---
    (print_length, Qprint_length, "print-length"),
    (print_level, Qprint_level, "print-level"),
    (print_escape_newlines, Qprint_escape_newlines, "print-escape-newlines"),
    (print_escape_control_characters, Qprint_escape_control_characters, "print-escape-control-characters"),
    (print_escape_nonascii, Qprint_escape_nonascii, "print-escape-nonascii"),
    (print_quoted, Qprint_quoted, "print-quoted"),
    (print_gensym, Qprint_gensym, "print-gensym"),
    (print_circle, Qprint_circle, "print-circle"),
    (standard_output, Qstandard_output, "standard-output"),
    (external_debugging_output, Qexternal_debugging_output, "external-debugging-output"),
    (gc_cons_threshold, Qgc_cons_threshold, "gc-cons-threshold"),
    (gc_cons_percentage, Qgc_cons_percentage, "gc-cons-percentage"),
    (purify_flag, Qpurify_flag, "purify-flag"),
    (load_file_name, Qload_file_name, "load-file-name"),
    (load_in_progress, Qload_in_progress, "load-in-progress"),
    (current_load_list, Qcurrent_load_list, "current-load-list"),
    (load_history, Qload_history, "load-history"),
    (obarray_cache, Qobarray_cache, "obarray-cache"),
    (char_table_extra_slots, Qchar_table_extra_slots, "char-table-extra-slots"),
    // C: syms_of_chartab.
    (char_code_property_table, Qchar_code_property_table, "char-code-property-table"),
    (char_code_property_alist, Qchar_code_property_alist, "char-code-property-alist"),
    (noninteractive, Qnoninteractive, "noninteractive"),
    (emacs_version, Qemacs_version, "emacs-version"),
    (unix, Qunix, "unix"),
    (keymap, Qkeymap, "keymap"),
    (lisp_eval_depth_reserve, Qlisp_eval_depth_reserve, "lisp-eval-depth-reserve"),
    (max_lisp_eval_depth, Qmax_lisp_eval_depth, "max-lisp-eval-depth"),
    (quit_flag, Qquit_flag, "quit-flag"),
    (debug_on_error, Qdebug_on_error, "debug-on-error"),
    (debug_ignored_errors, Qdebug_ignored_errors, "debug-ignored-errors"),
    (debug_on_quit, Qdebug_on_quit, "debug-on-quit"),
    (debug_on_next_call, Qdebug_on_next_call, "debug-on-next-call"),
    (debug_on_signal, Qdebug_on_signal, "debug-on-signal"),
    (signal_hook_function, Qsignal_hook_function, "signal-hook-function"),
    (internal_make_interpreted_closure_function, Qinternal_make_interpreted_closure_function, "internal-make-interpreted-closure-function"),
    (most_positive_fixnum, Qmost_positive_fixnum, "most-positive-fixnum"),
    (most_negative_fixnum, Qmost_negative_fixnum, "most-negative-fixnum"),
    (file_error, Qfile_error, "file-error"),
    (error_message_string, Qerror_message_string, "error-message-string"),
    (integer_width, Qinteger_width, "integer-width"),
    (Crehash_size, QCrehash_size, ":rehash-size"),
    (Crehash_threshold, QCrehash_threshold, ":rehash-threshold"),
    (md5, Qmd5, "md5"),
    (sha1, Qsha1, "sha1"),
    (sha224, Qsha224, "sha224"),
    (sha256, Qsha256, "sha256"),
    (sha384, Qsha384, "sha384"),
    (sha512, Qsha512, "sha512"),
    (widget_type, Qwidget_type, "widget-type"),
    (raw_text, Qraw_text, "raw-text"),
    (utf_8, Qutf_8, "utf-8"),
    (coding_system_error, Qcoding_system_error, "coding-system-error"),
    (load_suffixes, Qload_suffixes, "load-suffixes"),
    (load_file_rep_suffixes, Qload_file_rep_suffixes, "load-file-rep-suffixes"),
    (grave, Qgrave, "grave"),
    (straight, Qstraight, "straight"),
    (curve, Qcurve, "curve"),
    (text_quoting_style, Qtext_quoting_style, "text-quoting-style"),
    (internal__text_quoting_flag, Qinternal__text_quoting_flag, "internal--text-quoting-flag"),
    (standard_display_table, Qstandard_display_table, "standard-display-table"),
    (case_fold_search, Qcase_fold_search, "case-fold-search"),
    (binary_as_unsigned, Qbinary_as_unsigned, "binary-as-unsigned"),
    (inhibit_message, Qinhibit_message, "inhibit-message"),
    (propertize, Qpropertize, "propertize"),
    // Phase 3: buffers, markers, insdel.c, undo.c (C: DEFSYMs of
    // syms_of_buffer / syms_of_insdel / syms_of_undo / syms_of_editfns).
    (buffer_live_p, Qbuffer_live_p, "buffer-live-p"),
    (fundamental_mode, Qfundamental_mode, "fundamental-mode"),
    (permanent_local, Qpermanent_local, "permanent-local"),
    (permanent_local_hook, Qpermanent_local_hook, "permanent-local-hook"),
    (kill_buffer_hook, Qkill_buffer_hook, "kill-buffer-hook"),
    (kill_buffer_query_functions, Qkill_buffer_query_functions, "kill-buffer-query-functions"),
    (buffer_list_update_hook, Qbuffer_list_update_hook, "buffer-list-update-hook"),
    (change_major_mode_hook, Qchange_major_mode_hook, "change-major-mode-hook"),
    (before_change_functions, Qbefore_change_functions, "before-change-functions"),
    (after_change_functions, Qafter_change_functions, "after-change-functions"),
    (first_change_hook, Qfirst_change_hook, "first-change-hook"),
    (inhibit_modification_hooks, Qinhibit_modification_hooks, "inhibit-modification-hooks"),
    (inhibit_read_only, Qinhibit_read_only, "inhibit-read-only"),
    (transient_mark_mode, Qtransient_mark_mode, "transient-mark-mode"),
    (mark_even_if_inactive, Qmark_even_if_inactive, "mark-even-if-inactive"),
    (buffer_undo_list, Qbuffer_undo_list, "buffer-undo-list"),
    (undo_auto__undoable_change, Qundo_auto__undoable_change, "undo-auto--undoable-change"),
    (undo_auto__last_boundary_cause, Qundo_auto__last_boundary_cause, "undo-auto--last-boundary-cause"),
    (explicit, Qexplicit, "explicit"),
    (apply, Qapply, "apply"),
    (deactivate_mark, Qdeactivate_mark, "deactivate-mark"),
    (get_scratch_buffer_create, Qget_scratch_buffer_create, "get-scratch-buffer-create"),
    (combine_after_change_calls, Qcombine_after_change_calls, "combine-after-change-calls"),
    (undo_inhibit_record_point, Qundo_inhibit_record_point, "undo-inhibit-record-point"),
    (undo_limit, Qundo_limit, "undo-limit"),
    (undo_strong_limit, Qundo_strong_limit, "undo-strong-limit"),
    (undo_outer_limit, Qundo_outer_limit, "undo-outer-limit"),
    (undo_outer_limit_function, Qundo_outer_limit_function, "undo-outer-limit-function"),
    (overwrite_mode, Qoverwrite_mode, "overwrite-mode"),
    (fraction, Qfraction, "fraction"),
    (vertical_scroll_bar, Qvertical_scroll_bar, "vertical-scroll-bar"),
    (horizontal_scroll_bar, Qhorizontal_scroll_bar, "horizontal-scroll-bar"),
    (autosaved, Qautosaved, "autosaved"),
    (set_buffer_multibyte, Qset_buffer_multibyte, "set-buffer-multibyte"),
    (kill_buffer_delete_auto_save_files, Qkill_buffer_delete_auto_save_files, "kill-buffer-delete-auto-save-files"),
    (delete_auto_save_files, Qdelete_auto_save_files, "delete-auto-save-files"),
    (clone_indirect_buffer_hook, Qclone_indirect_buffer_hook, "clone-indirect-buffer-hook"),
    (long_line_threshold, Qlong_line_threshold, "long-line-threshold"),
    (long_line_optimizations_region_size, Qlong_line_optimizations_region_size, "long-line-optimizations-region-size"),
    (long_line_optimizations_bol_search_limit, Qlong_line_optimizations_bol_search_limit, "long-line-optimizations-bol-search-limit"),
    (large_hscroll_threshold, Qlarge_hscroll_threshold, "large-hscroll-threshold"),
    (inhibit_field_text_motion, Qinhibit_field_text_motion, "inhibit-field-text-motion"),
    (buffer_access_fontify_functions, Qbuffer_access_fontify_functions, "buffer-access-fontify-functions"),
    (buffer_access_fontified_property, Qbuffer_access_fontified_property, "buffer-access-fontified-property"),
    (field, Qfield, "field"),
    (uniquify__rename_buffer_advice, Quniquify__rename_buffer_advice, "uniquify--rename-buffer-advice"),
    (rename_auto_save_file, Qrename_auto_save_file, "rename-auto-save-file"),
    (kill_buffer__possibly_save, Qkill_buffer__possibly_save, "kill-buffer--possibly-save"),
    (mode_class, Qmode_class, "mode-class"),
    (protected_field, Qprotected_field, "protected-field"),
    (standard_input, Qstandard_input, "standard-input"),
    (read_char, Qread_char, "read-char"),
    (choice, Qchoice, "choice"),
    (range, Qrange, "range"),
}

/// Number of builtin symbols; the first `N_BUILTIN_SYMBOLS` arena slots
/// are roots of every collection (C: `visit_static_gc_roots` marks all of
/// `lispsym`) and are never swept.
pub(crate) const N_BUILTIN_SYMBOLS: usize = BUILTIN_SYMBOL_NAMES.len();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qnil_is_zero_word() {
        assert_eq!(Qnil, LispObject::NIL);
        assert!(Qnil.is_symbol());
    }

    #[test]
    fn builtins_have_fixed_indices() {
        assert_eq!(Qnil.symbol_idx(), SymbolIdx(0));
        assert_eq!(Qt.symbol_idx(), SymbolIdx(1));
        assert_eq!(Qunbound.symbol_idx(), SymbolIdx(2));
        assert_eq!(Qcomma_at.symbol_idx(), SymbolIdx(7));
        assert_eq!(Qsetq.symbol_idx(), SymbolIdx(8));
        assert_eq!(N_BUILTIN_SYMBOLS, BUILTIN_SYMBOL_NAMES.len());
    }

    #[test]
    fn builtin_names_are_unique() {
        let mut names: Vec<&str> = BUILTIN_SYMBOL_NAMES.to_vec();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "duplicate builtin symbol name");
    }
}
