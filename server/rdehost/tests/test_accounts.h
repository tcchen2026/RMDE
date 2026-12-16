// SPDX-License-Identifier: Apache-2.0
#ifndef RDEHOST_TEST_ACCOUNTS_H
#define RDEHOST_TEST_ACCOUNTS_H
#include <stdio.h>
#include <stdlib.h>
#include <sys/types.h>
#include <unistd.h>

static int test_account_matches(uid_t real, uid_t effective) {
#define RDEHOST_TEST_ACCOUNT(name, uid) \
    if (real == uid) return effective == uid;
#include "test_accounts.inc"
#undef RDEHOST_TEST_ACCOUNT
    return 0;
}

static void test_require_account(void) {
    if (!test_account_matches(getuid(), geteuid())) {
        fputs("tests require matching real and effective UIDs from the test account list\n", stderr);
        exit(EXIT_FAILURE);
    }
}
#endif
