// SPDX-License-Identifier: GPL-3.0-only WITH AdditionRef-Alaya-system-library-exception
/*
 * Complex multiplication helpers a C compiler calls for `x * y` on
 * complex numbers (__mulsc3, __muldc3, __mulxc3, and __multc3 where long
 * double is 128 bits). Normally they come with the compiler's own
 * runtime library; Alaya builds musl without one, so here they are.
 *
 * The algorithm is the one in the C standard (C11 Annex G, G.5.1,
 * example 1): the plain formula, and when it gives NaN for both parts,
 * a recovery that turns infinities into the infinities they should be.
 * Only real arithmetic is used, so this never calls itself.
 */

#define MUL(NAME, T, CT)                                                     \
    CT NAME(T a, T b, T c, T d)                                              \
    {                                                                        \
        T ac = a * c, bd = b * d, ad = a * d, bc = b * c;                    \
        T x = ac - bd, y = ad + bc;                                          \
        if (__builtin_isnan(x) && __builtin_isnan(y)) {                      \
            int recalc = 0;                                                  \
            if (__builtin_isinf(a) || __builtin_isinf(b)) {                  \
                a = __builtin_copysign(__builtin_isinf(a) ? 1 : 0, a);       \
                b = __builtin_copysign(__builtin_isinf(b) ? 1 : 0, b);       \
                if (__builtin_isnan(c)) c = __builtin_copysign(0, c);        \
                if (__builtin_isnan(d)) d = __builtin_copysign(0, d);        \
                recalc = 1;                                                  \
            }                                                                \
            if (__builtin_isinf(c) || __builtin_isinf(d)) {                  \
                c = __builtin_copysign(__builtin_isinf(c) ? 1 : 0, c);       \
                d = __builtin_copysign(__builtin_isinf(d) ? 1 : 0, d);       \
                if (__builtin_isnan(a)) a = __builtin_copysign(0, a);        \
                if (__builtin_isnan(b)) b = __builtin_copysign(0, b);        \
                recalc = 1;                                                  \
            }                                                                \
            if (!recalc && (__builtin_isinf(ac) || __builtin_isinf(bd) ||    \
                            __builtin_isinf(ad) || __builtin_isinf(bc))) {   \
                if (__builtin_isnan(a)) a = __builtin_copysign(0, a);        \
                if (__builtin_isnan(b)) b = __builtin_copysign(0, b);        \
                if (__builtin_isnan(c)) c = __builtin_copysign(0, c);        \
                if (__builtin_isnan(d)) d = __builtin_copysign(0, d);        \
                recalc = 1;                                                  \
            }                                                                \
            if (recalc) {                                                    \
                x = __builtin_inf() * (a * c - b * d);                       \
                y = __builtin_inf() * (a * d + b * c);                       \
            }                                                                \
        }                                                                    \
        CT z;                                                                \
        __real__ z = x;                                                      \
        __imag__ z = y;                                                      \
        return z;                                                            \
    }

MUL(__mulsc3, float, _Complex float)
MUL(__muldc3, double, _Complex double)
#if __LDBL_MANT_DIG__ == 64
MUL(__mulxc3, long double, _Complex long double)
#elif __LDBL_MANT_DIG__ == 113
MUL(__multc3, long double, _Complex long double)
#endif
