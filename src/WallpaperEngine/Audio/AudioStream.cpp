#include "AudioStream.h"
#include "AudioContext.h"
#include "WallpaperEngine/Audio/Drivers/AudioDriver.h"
#include "WallpaperEngine/Logging/Log.h"

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libswresample/swresample.h>
}

#include <SDL.h>
#include <algorithm>
#include <condition_variable>
#include <deque>
#include <thread>
#include <vector>

#ifndef FF_API_OLD_CHANNEL_LAYOUT
#define FF_API_OLD_CHANNEL_LAYOUT (LIBAVUTIL_VERSION_MAJOR < 59)
#endif

namespace WallpaperEngine::Audio {
namespace {
    int readData (void* userdata, uint8_t* buffer, const int size) noexcept {
	try {
	    auto& input = *static_cast<std::istream*> (userdata);
	    input.read (reinterpret_cast<char*> (buffer), size);
	    if (input.bad () || (input.fail () && !input.eof ())) {
		return AVERROR (EIO);
	    }
	    return input.gcount () > 0 ? static_cast<int> (input.gcount ()) : AVERROR_EOF;
	} catch (...) {
	    return AVERROR (EIO);
	}
    }

    int64_t seekData (void* userdata, const int64_t offset, const int whence) noexcept {
	try {
	    auto& input = *static_cast<std::istream*> (userdata);
	    input.clear ();

	    if (whence & AVSEEK_SIZE) {
		const auto current = input.tellg ();
		input.seekg (0, std::ios::end);
		const auto size = input.tellg ();
		input.seekg (current);
		return size;
	    }

	    switch (whence & ~AVSEEK_FORCE) {
		case SEEK_SET:
		    input.seekg (offset, std::ios::beg);
		    break;
		case SEEK_CUR:
		    input.seekg (offset, std::ios::cur);
		    break;
		case SEEK_END:
		    input.seekg (offset, std::ios::end);
		    break;
		default:
		    return AVERROR (EINVAL);
	    }
	    return input ? static_cast<int64_t> (input.tellg ()) : AVERROR (EIO);
	} catch (...) {
	    return AVERROR (EIO);
	}
    }
}

struct AudioStream::Playback {
    explicit Playback (Data::Utils::ReadStreamSharedPtr input, const AudioContext& audio, bool repeat) :
	buffer (std::move (input)), outputFormat (audio.getFormat ()), outputChannels (audio.getChannels ()),
	outputRate (audio.getSampleRate ()), repeat (repeat) { }

    ~Playback () {
	if (worker.joinable ()) {
	    worker.request_stop ();
	    worker.join ();
	}
	swr_free (&resampler);
	av_frame_free (&frame);
	av_packet_free (&packet);
	avcodec_free_context (&codec);
	avformat_close_input (&format);
	if (io) {
	    av_freep (&io->buffer);
	    avio_context_free (&io);
	}
    }

    void start () {
	constexpr int ioBufferSize = 4096;
	auto* ioBuffer = static_cast<uint8_t*> (av_malloc (ioBufferSize));
	if (!ioBuffer) {
	    throw std::bad_alloc ();
	}
	io = avio_alloc_context (ioBuffer, ioBufferSize, 0, buffer.get (), readData, nullptr, seekData);
	if (!io) {
	    av_free (ioBuffer);
	    throw std::bad_alloc ();
	}
	format = avformat_alloc_context ();
	if (!format) {
	    throw std::bad_alloc ();
	}
	format->pb = io;
	format->flags |= AVFMT_FLAG_CUSTOM_IO;
	if (avformat_open_input (&format, nullptr, nullptr, nullptr) < 0
	    || avformat_find_stream_info (format, nullptr) < 0) {
	    sLog.exception ("Cannot read audio file");
	}

	for (unsigned i = 0; i < format->nb_streams; ++i) {
	    if (format->streams[i]->codecpar->codec_type == AVMEDIA_TYPE_AUDIO) {
		stream = static_cast<int> (i);
		break;
	    }
	}
	if (stream < 0) {
	    sLog.exception ("Cannot find an audio stream");
	}
	const auto* parameters = format->streams[stream]->codecpar;
	const AVCodec* decoder = avcodec_find_decoder (parameters->codec_id);
	if (!decoder) {
	    sLog.exception ("Cannot find an audio decoder");
	}
	codec = avcodec_alloc_context3 (decoder);
	if (!codec || avcodec_parameters_to_context (codec, parameters) < 0
	    || avcodec_open2 (codec, decoder, nullptr) < 0) {
	    sLog.exception ("Cannot initialize audio decoder");
	}

#if FF_API_OLD_CHANNEL_LAYOUT
	resampler = swr_alloc_set_opts (
	    nullptr, av_get_default_channel_layout (outputChannels), outputFormat, outputRate,
	    codec->channel_layout ? codec->channel_layout : av_get_default_channel_layout (codec->channels),
	    codec->sample_fmt, codec->sample_rate, 0, nullptr
	);
#else
	AVChannelLayout layout {};
	av_channel_layout_default (&layout, outputChannels);
	const int result = swr_alloc_set_opts2 (
	    &resampler, &layout, outputFormat, outputRate, &codec->ch_layout, codec->sample_fmt, codec->sample_rate, 0,
	    nullptr
	);
	av_channel_layout_uninit (&layout);
	if (result < 0) {
	    sLog.exception ("Cannot configure audio resampling");
	}
#endif
	if (!resampler || swr_init (resampler) < 0) {
	    sLog.exception ("Cannot initialize audio resampling");
	}
	packet = av_packet_alloc ();
	frame = av_frame_alloc ();
	if (!packet || !frame) {
	    throw std::bad_alloc ();
	}

	worker = std::jthread ([this] (std::stop_token stop) {
	    try {
		decode (stop);
	    } catch (...) {
		// End playback if decoding or buffering fails on the worker.
	    }
	    const std::lock_guard lock (mutex);
	    decoded = true;
	});
    }

    bool convert (const std::stop_token stop, const uint8_t** samples, int count) {
	const int maxSamples = swr_get_out_samples (resampler, count);
	const int stride = outputChannels * av_get_bytes_per_sample (outputFormat);
	if (maxSamples <= 0) {
	    return false;
	}

	std::vector<uint8_t> data (static_cast<size_t> (maxSamples) * stride);
	uint8_t* output = data.data ();
	const int converted = swr_convert (resampler, &output, maxSamples, samples, count);
	if (converted <= 0) {
	    return false;
	}
	data.resize (static_cast<size_t> (converted) * stride);

	std::unique_lock lock (mutex);
	const size_t capacity = static_cast<size_t> (outputRate) * stride;
	if (!space.wait (lock, stop, [&] { return queued < capacity; }) || stop.stop_requested ()) {
	    return false;
	}
	const size_t bytes = data.size ();
	pcm.push_back (std::move (data));
	queued += bytes;
	return true;
    }

    bool receive (std::stop_token stop) {
	bool produced = false;
	while (!stop.stop_requested () && avcodec_receive_frame (codec, frame) == 0) {
	    produced |= convert (stop, const_cast<const uint8_t**> (frame->extended_data), frame->nb_samples);
	    av_frame_unref (frame);
	}
	return produced;
    }

    void decode (std::stop_token stop) {
	do {
	    bool produced = false;
	    int result = 0;
	    while (!stop.stop_requested () && (result = av_read_frame (format, packet)) >= 0) {
		if (packet->stream_index == stream && avcodec_send_packet (codec, packet) >= 0) {
		    produced |= receive (stop);
		}
		av_packet_unref (packet);
	    }
	    if (stop.stop_requested () || result != AVERROR_EOF) {
		return;
	    }

	    if (avcodec_send_packet (codec, nullptr) >= 0) {
		produced |= receive (stop);
	    }
	    while (!stop.stop_requested () && convert (stop, nullptr, 0)) {
		produced = true;
	    }
	    if (!repeat || !produced || stop.stop_requested ()
		|| av_seek_frame (format, stream, 0, AVSEEK_FLAG_BACKWARD) < 0) {
		return;
	    }
	    avcodec_flush_buffers (codec);
	} while (!stop.stop_requested ());
    }

    Data::Utils::ReadStreamSharedPtr buffer;
    const AVSampleFormat outputFormat;
    const int outputChannels;
    const int outputRate;
    const bool repeat;

    AVIOContext* io = nullptr;
    AVFormatContext* format = nullptr;
    AVCodecContext* codec = nullptr;
    SwrContext* resampler = nullptr;
    AVPacket* packet = nullptr;
    AVFrame* frame = nullptr;
    int stream = -1;

    std::mutex mutex;
    std::condition_variable_any space;
    std::deque<std::vector<uint8_t>> pcm;
    bool decoded = false;
    bool paused = false;
    size_t queued = 0;
    size_t offset = 0;
    std::jthread worker;
};

AudioStream::AudioStream (AudioContext& audio, Data::Utils::ReadStreamSharedPtr buffer, const bool repeat) :
    m_audio (audio) {
    if (!audio.isPlaybackAvailable () || !buffer) {
	sLog.exception ("Audio playback requires an output device and an input stream");
    }

    this->m_playback = std::make_unique<Playback> (std::move (buffer), audio, repeat);
    this->m_playback->start ();
    audio.getDriver ().addStream (*this);
}

AudioStream::~AudioStream () {
    // The device lock waits for an in-flight callback before playback state can be released.
    this->m_audio.getDriver ().removeStream (*this);
}

bool AudioStream::finished () const {
    const std::lock_guard lock (m_playback->mutex);
    return m_playback->decoded && m_playback->pcm.empty ();
}

void AudioStream::setPaused (bool paused) {
    const std::lock_guard lock (m_playback->mutex);
    m_playback->paused = paused;
}

void AudioStream::mix (uint8_t* destination, const int length, const int volume) noexcept {
    auto& playback = *this->m_playback;
    const std::unique_lock lock (playback.mutex, std::try_to_lock);
    if (!lock.owns_lock () || playback.paused) {
	return;
    }

    size_t remaining = length;
    while (remaining > 0 && !playback.pcm.empty ()) {
	const auto& data = playback.pcm.front ();
	const size_t count = std::min (remaining, data.size () - playback.offset);
	SDL_MixAudioFormat (destination, data.data () + playback.offset, AUDIO_F32SYS, count, volume);
	destination += count;
	remaining -= count;
	playback.offset += count;
	playback.queued -= count;
	if (playback.offset == data.size ()) {
	    playback.pcm.pop_front ();
	    playback.offset = 0;
	}
    }
    playback.space.notify_one ();
}
} // namespace WallpaperEngine::Audio
