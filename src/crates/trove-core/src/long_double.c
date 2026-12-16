/* INCRBYFLOAT: Rust has no type like the 80-bit long double of x86-64. */

#include <ctype.h>
#include <errno.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* The longest result: a sign, 4,933 digits, the point, 17 digits and the zero byte */
#define OUT_SIZE 5200

/* The whole text must be one finite or infinite number. */
static int parse(const char *text, long double *number) {
    char *end;
    errno = 0;
    *number = strtold(text, &end);
    if (end == text || *end != '\0' || isspace((unsigned char)text[0]) || isnan(*number)) return 0;
    /* Too large, or so small that it became zero */
    return !(errno == ERANGE && (isinf(*number) || *number == 0));
}

/* Returns 0 with the sum in out, 1 if a or b is not a number, 2 if the sum is NaN or infinite. */
int trove_add_float(const char *a, const char *b, char out[OUT_SIZE]) {
    long double x, y;
    if (!parse(a, &x) || !parse(b, &y)) return 1;
    x += y;
    if (isnan(x) || isinf(x)) return 2;
    snprintf(out, OUT_SIZE, "%.17Lf", x);
    char *last = out + strlen(out) - 1;
    while (*last == '0') *last-- = '\0';
    if (*last == '.') *last = '\0';
    if (strcmp(out, "-0") == 0) strcpy(out, "0");
    return 0;
}
