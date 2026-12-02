// Thin C wrapper over the sherpa-onnx C API.
//
// Keeping the structs on this side of the FFI means the Rust code never has to
// mirror sherpa-onnx's layout by hand: the header is the single source of truth.

#include <stdlib.h>
#include <string.h>

#include "c-api.h"

VC_EXPORT void *vc_recognizer_create(const char *encoder, const char *decoder,
                                    const char *joiner, const char *tokens,
                                    int num_threads, int debug) {
  SherpaOnnxOfflineRecognizerConfig config;
  memset(&config, 0, sizeof(config));

  config.feat_config.sample_rate = 16000;
  config.feat_config.feature_dim = 80;
  config.model_config.transducer.encoder = encoder;
  config.model_config.transducer.decoder = decoder;
  config.model_config.transducer.joiner = joiner;
  config.model_config.tokens = tokens;
  config.model_config.num_threads = num_threads;
  config.model_config.debug = debug;
  config.model_config.provider = "cpu";
  config.model_config.model_type = "nemo_transducer";
  config.decoding_method = "greedy_search";
  config.max_active_paths = 4;

  const SherpaOnnxOfflineRecognizer *recognizer =
      SherpaOnnxCreateOfflineRecognizer(&config);
  return (void *)recognizer;
}

VC_EXPORT void vc_recognizer_destroy(void *handle) {
  if (handle) SherpaOnnxDestroyOfflineRecognizer((const SherpaOnnxOfflineRecognizer *)handle);
}

// Returns a heap copy of the text (caller frees with vc_text_free), or NULL on
// failure. An empty transcript comes back as an empty string, not NULL.
VC_EXPORT char *vc_transcribe(void *handle, const float *samples, int32_t count) {
  if (!handle) return NULL;
  const SherpaOnnxOfflineRecognizer *recognizer =
      (const SherpaOnnxOfflineRecognizer *)handle;
  const SherpaOnnxOfflineStream *stream = SherpaOnnxCreateOfflineStream(recognizer);
  if (!stream) return NULL;

  SherpaOnnxAcceptWaveformOffline(stream, 16000, samples, count);
  SherpaOnnxDecodeOfflineStream(recognizer, stream);

  const SherpaOnnxOfflineRecognizerResult *result =
      SherpaOnnxGetOfflineStreamResult(stream);
  char *text = NULL;
  if (result && result->text) {
    size_t len = strlen(result->text);
    text = (char *)malloc(len + 1);
    if (text) memcpy(text, result->text, len + 1);
  }
  if (result) SherpaOnnxDestroyOfflineRecognizerResult(result);
  SherpaOnnxDestroyOfflineStream(stream);
  return text;
}

VC_EXPORT void vc_text_free(char *text) { free(text); }
