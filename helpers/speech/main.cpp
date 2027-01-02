#include <licenses.h>
#include <transcribe.h>

#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

#include <sys/resource.h>

namespace {

bool read_all(void * to, size_t n) {
    return n == 0 || std::fread(to, 1, n, stdin) == n;
}

void quiet(transcribe_log_level level, const char * msg, void *) {
    if (level == TRANSCRIBE_LOG_LEVEL_ERROR) {
        std::fputs(msg, stderr);
    }
}

std::string quoted(const char * s) {
    std::string out = "\"";
    for (; *s; ++s) {
        const unsigned char c = static_cast<unsigned char>(*s);
        if (c == '"' || c == '\\') {
            out += '\\';
            out += static_cast<char>(c);
        } else if (c < 0x20) {
            char hex[8];
            std::snprintf(hex, sizeof hex, "\\u%04x", c);
            out += hex;
        } else {
            out += static_cast<char>(c);
        }
    }
    return out + '"';
}

bool used_up(void * left) {
    return --*static_cast<int *>(left) < 0;
}

struct Ask {
    uint32_t id;
    uint32_t samples;
    char     language[8];
    uint32_t words;
};

}

int main(int argc, char ** argv) {
    if (argc == 2 && std::string(argv[1]) == "licenses") {
        for (const char * license : LICENSES) {
            std::fputs(license, stdout);
        }
        return 0;
    }
    if (argc != 3) {
        std::fputs("usage: corra-speech MODEL THREADS\n       corra-speech licenses\n", stderr);
        return 2;
    }
    if (setpriority(PRIO_PROCESS, 0, 10) != 0) {
        std::perror("corra-speech: couldn't lower its priority");
    }
    transcribe_log_set(quiet, nullptr);
    transcribe_session_params session;
    transcribe_session_params_init(&session);
    session.n_threads = std::atoi(argv[2]);
    transcribe_model_load_params load;
    transcribe_model_load_params_init(&load);
    transcribe_session * s = nullptr;
    if (const auto st = transcribe_open(argv[1], &load, &session, &s); st != TRANSCRIBE_OK) {
        std::fprintf(stderr, "couldn't open the model: %s\n", transcribe_status_string(st));
        return 1;
    }
    int tokens_left = 0;
    transcribe_set_abort_callback(s, used_up, &tokens_left);
    std::puts("{\"ready\":true}");
    std::fflush(stdout);
    Ask                  ask;
    std::vector<int16_t> pcm;
    std::vector<float>   audio;
    std::string          words;
    while (read_all(&ask, sizeof ask)) {
        ask.language[sizeof ask.language - 1] = 0;
        words.resize(ask.words);
        if (!read_all(words.data(), words.size())) {
            break;
        }
        std::vector<const char *> told;
        for (char & c : words) {
            if (told.empty() || &c == words.data() || *(&c - 1) == 0) {
                told.push_back(&c);
            }
            if (c == '\n') {
                c = 0;
            }
        }
        pcm.resize(ask.samples);
        if (!read_all(pcm.data(), pcm.size() * sizeof(int16_t))) {
            break;
        }
        audio.resize(pcm.size());
        for (size_t i = 0; i < pcm.size(); ++i) {
            audio[i] = static_cast<float>(pcm[i]) / 32768.0f;
        }
        transcribe_run_params run;
        transcribe_run_params_init(&run);
        run.language         = ask.language[0] ? ask.language : nullptr;
        run.transcript_style = TRANSCRIBE_TRANSCRIPT_STYLE_CLEAN;
        run.vocabulary       = told.data();
        run.n_vocabulary     = static_cast<int32_t>(told.size());
        tokens_left = 40 + static_cast<int>(20 * (audio.size() / 16000));
        const auto began = std::chrono::steady_clock::now();
        const auto st    = transcribe_run(s, audio.data(), static_cast<int>(audio.size()), &run);
        const auto ms    = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - began).count();
        const bool cut   = st == TRANSCRIBE_ERR_ABORTED || st == TRANSCRIBE_ERR_OUTPUT_TRUNCATED || st == TRANSCRIBE_ERR_OUTPUT_REPETITION;
        if (st == TRANSCRIBE_OK || cut) {
            std::printf("{\"id\":%u,\"ms\":%lld,\"cut\":%s,\"text\":%s}\n", ask.id, static_cast<long long>(ms), cut ? "true" : "false", quoted(transcribe_full_text(s)).c_str());
        } else {
            std::printf("{\"id\":%u,\"ms\":%lld,\"error\":%s}\n", ask.id, static_cast<long long>(ms), quoted(transcribe_status_string(st)).c_str());
        }
        std::fflush(stdout);
    }
    transcribe_close(s);
    return 0;
}
