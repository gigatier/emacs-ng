;;; special-forms.el --- eval.c special forms, binding, non-local exits  -*- lexical-binding: t -*-
;; Each top-level form is evaluated with (eval FORM t) by the driver and
;; its value (or (ERR . error-object)) printed; see driver.el.

;; quote / function
(quote x)
'(1 . 2)
(function car)
#'car
(eval '(quote 1 2) t)
(eval '(quote) t)
(eval '(function) t)
(eval '(function foo))

;; and / or
(and)
(or)
(and 1 2)
(and 1 nil 3)
(or nil 2)
(or nil nil)
(and 1 (or nil 'x) 'last)

;; if / cond / progn / prog1
(if nil 1)
(if nil 1 2 3)
(if t 1 2 3)
(eval '(if) t)
(eval '(if 1) t)
(cond)
(cond (nil 1) (2))
(cond (nil 1) (2 3 4))
(cond ((eq 1 2) 'a) ((eq 1 1) 'b) (t 'c))
(eval '(cond (1 . 2)) t)
(eval '(cond 5) t)
(progn)
(progn 1 2 3)
(eval '(progn . 5) t)
(prog1 1 2 3)
(eval '(prog1) t)

;; setq
(setq)
(setq sf-a 1 sf-b (+ sf-a 1))
sf-b
(eval '(setq x) t)
(eval '(setq t 1) t)
(eval '(setq nil 1) t)
(eval '(setq :kw 1) t)
(eval '(setq :kw :kw) t)

;; let / let*
(let () 5)
(let ((a 1) (b 2)) (list a b))
(let (a) a)
(let* ((a 1) (b (1+ a))) b)
(let ((a 1)) (let ((a 2) (b a)) (list a b)))
(let* ((a 1)) (let* ((a 2) (b a)) (list a b)))
(eval '(let ((x 1 2)) x) t)
(eval '(let* ((x 1 2)) x) t)
(eval '(let ((t 1)) t) t)
(eval '(let ((nil 1)) nil) t)
(eval '(let (("a" 1)) nil) t)
(eval '(let ((a 1) . b) a) t)
(eval '(let 5 a) t)
(eval '(let*) t)
(eval '(let) t)
(eval '(let* ((a 1) . b) a) t)

;; while
(let ((lst nil) (i 0)) (while (< i 3) (setq lst (cons i lst)) (setq i (1+ i))) lst)
(eval '(while) t)
(while nil)

;; catch / throw
(catch 'a (catch 'b (throw 'a 1)) 2)
(catch 'a (throw 'a 1) 2)
(catch 'a 1 2 3)
(catch 'tag (throw 'tag 42) 1)
(condition-case e (throw 'zz 1) (error e))
(condition-case e (throw 'zz 1) (no-catch (list 'caught e)))
(condition-case e (throw nil 1) (no-catch e))
(eval '(catch) t)
(catch 'a (catch 'a (throw 'a 'inner)) 'outer-done)

;; unwind-protect
(let ((log nil)) (list (unwind-protect 1 (setq log (cons 'u log))) log))
(let ((log nil)) (list (catch 'x (unwind-protect (throw 'x 1) (setq log (cons 'u log)))) log))
(let ((log nil)) (list (condition-case e (unwind-protect (car 1) (setq log (cons 'u log))) (error e)) log))
(let ((log nil)) (list (unwind-protect (unwind-protect 1 (setq log (cons 'inner log))) (setq log (cons 'outer log))) log))
(eval '(unwind-protect) t)
(condition-case e (unwind-protect (car 1) (car 2)) (error e))

;; condition-case
(condition-case e (car 1) (error e))
(condition-case e (car 1) (wrong-type-argument (list 'wta e)))
(condition-case e (car 1) (arith-error 'no) (error 'yes))
(condition-case e (car 1) ((arith-error wrong-type-argument) (list 'multi e)))
(condition-case e (car 1) (t e))
(condition-case nil (car 1) (error 'handled))
(condition-case e 5 (error e))
(condition-case e 5 (:success (list 'ok e)))
(condition-case e (car 1) (:success (list 'ok e)) (error (list 'err e)))
(condition-case nil (signal 'error '("x")) (:success 99))
(condition-case v (signal 'wrong-type-argument '(a b)) ((debug wrong-type-argument) (list 1 v)))
(eval '(condition-case 5 1 (error 2)) t)
(eval '(condition-case nil 1 5) t)
(eval '(condition-case nil 1 ("a" 5)) t)
(eval '(condition-case) t)
(condition-case e (condition-case e2 (car 1) (arith-error 'inner)) (error (list 'outer e)))
(condition-case e (condition-case e2 (car 1) (error (signal 'arith-error nil))) (arith-error (list 'rethrown e)))
(let ((x 1)) (condition-case e (car 1) (error (list x e))))
(condition-case e (signal 'foo '(1 2)) (t e))
(condition-case e (signal 'foo '(1 2)) (foo e))
(condition-case e (signal nil nil) (t e))
(condition-case e (signal nil '(a b)) (t e))
(condition-case e (signal '(x y) nil) (t e))
(condition-case e (signal "str" nil) (t e))
(condition-case e (signal 'arith-error nil) (error e))
(condition-case e (signal 'overflow-error '(1)) (arith-error e))
(condition-case e (signal 'overflow-error '(1)) (range-error e))
(condition-case e (signal 'quit nil) (error 'error) (quit 'quit))

;; handler-bind-1
(let ((log nil)) (list (condition-case e (handler-bind-1 #'(lambda () (car 1)) '(error) #'(lambda (err) (setq log (cons (list 'seen err) log)))) (error (list 'cc e))) log))
(let ((log nil)) (list (catch 'out (handler-bind-1 #'(lambda () (car 1)) '(error) #'(lambda (err) (throw 'out (list 'thrown err))))) log))
(handler-bind-1 #'(lambda () 42))
(condition-case e (handler-bind-1 #'(lambda () 1) 'error) (error e))

;; error hierarchy
(get 'overflow-error 'error-conditions)
(get 'error 'error-conditions)
(get 'quit 'error-conditions)
(get 'arith-error 'error-conditions)
(get 'wrong-type-argument 'error-message)
(get 'excessive-lisp-nesting 'error-conditions)
