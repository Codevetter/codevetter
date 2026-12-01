#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static FILE *fixture_file(const char *directory, const char *name, const char *mode) {
    char path[PATH_MAX];
    int length = snprintf(path, sizeof(path), "%s/%s", directory, name);
    if (length < 0 || (size_t)length >= sizeof(path)) return NULL;
    return fopen(path, mode);
}

int main(int argc, char **argv) {
    const char *directory = getenv("CODEVETTER_UI_CI_FIXTURE");
    if (!directory || argc < 3 || strcmp(argv[1], "api") != 0) return 1;
    const char *endpoint = argv[argc - 1];
    const char *response;
    if (strstr(endpoint, "/actions/runs/17/jobs?")) {
        FILE *marker = fixture_file(directory, "jobs-requested", "a");
        if (!marker || fclose(marker) != 0) return 1;
        response = "jobs.json";
    } else if (strstr(endpoint, "/actions/runs?head_sha=")) {
        response = "runs.json";
    } else {
        return 1;
    }

    FILE *input = fixture_file(directory, response, "r");
    if (!input) return 1;
    char buffer[4096];
    size_t count;
    while ((count = fread(buffer, 1, sizeof(buffer), input)) > 0) {
        if (fwrite(buffer, 1, count, stdout) != count) {
            fclose(input);
            return 1;
        }
    }
    int failed = ferror(input);
    fclose(input);
    return failed ? 1 : 0;
}
