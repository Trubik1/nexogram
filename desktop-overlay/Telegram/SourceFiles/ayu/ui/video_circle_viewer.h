#pragma once

#include "core/application.h"
#include "core/core_settings.h"
#include "data/data_document.h"
#include "data/data_file_origin.h"
#include "history/history_item.h"
#include "media/player/media_player_instance.h"
#include "media/streaming/media_streaming_instance.h"
#include "media/streaming/media_streaming_player.h"
#include "ui/painter.h"
#include "ui/rp_widget.h"
#include "window/window_controller.h"
#include "window/window_session_controller.h"

#include <QtCore/QTimer>
#include <QtGui/QKeyEvent>
#include <QtGui/QMouseEvent>
#include <QtGui/QPainterPath>
#include <QtGui/QWheelEvent>

#include <algorithm>

namespace Ayu::Ui {

class VideoCircleViewer final : public ::Ui::RpWidget {
public:
	VideoCircleViewer(
		not_null<QWidget*> parent,
		not_null<DocumentData*> document,
		FullMsgId itemId)
	: RpWidget(parent)
	, _document(document)
	, _instance(
		document,
		Data::FileOrigin(itemId),
		[=] { update(); }) {
		setAttribute(Qt::WA_DeleteOnClose, true);
		setFocusPolicy(Qt::StrongFocus);
		setMouseTracking(true);

		if (parent) {
			setGeometry(parent->rect());
			parent->installEventFilter(this);
		}

		// Pause any background voice/round playback cleanly.
		::Media::Player::instance()->stop();

		if (_instance.valid()) {
			_instance.setPriority(10);
			_instance.lockPlayer();
			::Media::Streaming::PlaybackOptions opts;
			opts.hwAllowed = Core::App().settings().hardwareAcceleratedVideo();
			opts.seekable = true;
			if (_document->hasDuration()) {
				opts.durationOverride = _document->duration();
			}
			_instance.play(opts);
			_instance.player().updates(
			) | rpl::on_next_error([=](const ::Media::Streaming::Update &) {
				update();
			}, [](const ::Media::Streaming::Error &) {
			}, lifetime());
		}

		// Smooth 60fps refresh while playing so progress/frames stay crisp.
		const auto timer = new QTimer(this);
		timer->setInterval(33);
		QObject::connect(timer, &QTimer::timeout, this, [=] {
			if (_instance.active() && !_instance.paused()) {
				update();
			}
		});
		timer->start();

		show();
		raise();
		setFocus();
	}

	~VideoCircleViewer() override {
		if (_instance.valid()) {
			_instance.unlockPlayer();
			_instance.stop();
		}
	}

protected:
	bool eventFilter(QObject *obj, QEvent *e) override {
		if (obj == parentWidget() && e->type() == QEvent::Resize) {
			setGeometry(parentWidget()->rect());
			update();
		}
		return RpWidget::eventFilter(obj, e);
	}

	void paintEvent(QPaintEvent *) override {
		QPainter p(this);
		p.setRenderHint(QPainter::Antialiasing, true);
		p.setRenderHint(QPainter::SmoothPixmapTransform, true);

		// Frosted dark Liquid Glass backdrop.
		p.fillRect(rect(), QColor(10, 14, 22, 224));

		const int minSide = std::min(width(), height() - 120);
		const int circleSize = std::clamp(int(minSide * 0.72), 260, 560);
		const QRect circleRect(
			(width() - circleSize) / 2,
			(height() - 72 - circleSize) / 2,
			circleSize,
			circleSize);
		_circleRect = circleRect;

		// Soft outer glow behind circle.
		for (int i = 3; i >= 1; --i) {
			const int expand = i * 8;
			p.setPen(Qt::NoPen);
			p.setBrush(QColor(0, 136, 255, 16 / i));
			p.drawEllipse(circleRect.adjusted(-expand, -expand, expand, expand));
		}

		// Circular video frame with initial zoom (> 1.0x).
		QImage frame;
		if (_instance.valid()) {
			if (_instance.player().ready()) {
				::Media::Streaming::FrameRequest req;
				frame = _instance.frame(req);
			}
			if (frame.isNull()) {
				frame = _instance.info().video.cover;
			}
		}

		p.save();
		QPainterPath clip;
		clip.addEllipse(circleRect);
		p.setClipPath(clip);
		p.fillRect(circleRect, QColor(20, 24, 34));

		if (!frame.isNull()) {
			const int zoomedSize = int(circleSize * _zoom);
			const QRect targetRect(
				circleRect.center().x() - zoomedSize / 2,
				circleRect.center().y() - zoomedSize / 2,
				zoomedSize,
				zoomedSize);
			p.drawImage(targetRect, frame);
			if (_instance.valid()) {
				_instance.markFrameShown();
			}
		}

		if (_instance.paused()) {
			p.fillRect(circleRect, QColor(0, 0, 0, 75));
			p.setPen(Qt::NoPen);
			p.setBrush(QColor(255, 255, 255, 230));
			const QPoint c = circleRect.center();
			QPolygon tri;
			tri << QPoint(c.x() - 14, c.y() - 22)
				<< QPoint(c.x() - 14, c.y() + 22)
				<< QPoint(c.x() + 22, c.y());
			p.drawPolygon(tri);
		}
		p.restore();

		// Liquid Glass border ring around circle.
		p.setPen(QPen(QColor(255, 255, 255, 65), 2.0));
		p.setBrush(Qt::NoBrush);
		p.drawEllipse(circleRect);

		// Bottom Liquid Glass Control Pill.
		const int pillW = std::min(width() - 40, 440);
		const int pillH = 54;
		const QRect pillRect(
			(width() - pillW) / 2,
			circleRect.bottom() + 24,
			pillW,
			pillH);
		_pillRect = pillRect;

		p.setPen(QPen(QColor(255, 255, 255, 42), 1.2));
		p.setBrush(QColor(24, 28, 38, 225));
		p.drawRoundedRect(pillRect, 27, 27);

		// Buttons inside pill: [Play/Pause] [Zoom-] [1.35x] [Zoom+] [Speed] [Close]
		const int btnY = pillRect.y() + 9;
		const int btnH = 36;
		int x = pillRect.x() + 14;

		_playRect = QRect(x, btnY, 42, btnH);
		x += 48;
		_zoomOutRect = QRect(x, btnY, 36, btnH);
		x += 40;
		const QRect zoomLabelRect(x, btnY, 54, btnH);
		x += 58;
		_zoomInRect = QRect(x, btnY, 36, btnH);
		x += 44;
		_speedRect = QRect(x, btnY, 54, btnH);

		_closeRect = QRect(pillRect.right() - 48, btnY, 38, btnH);

		auto drawPillBtn = [&](const QRect &r, const QString &txt, bool accent = false) {
			p.setPen(Qt::NoPen);
			p.setBrush(accent ? QColor(0, 136, 255, 210) : QColor(255, 255, 255, 22));
			p.drawRoundedRect(r, 18, 18);
			p.setPen(Qt::white);
			QFont f = font();
			f.setPixelSize(13);
			f.setWeight(QFont::DemiBold);
			p.setFont(f);
			p.drawText(r, Qt::AlignCenter, txt);
		};

		drawPillBtn(_playRect, _instance.paused() ? u"▶"_q : u"⏸"_q, true);
		drawPillBtn(_zoomOutRect, u"−"_q);
		p.setPen(QColor(210, 220, 235));
		QFont zf = font();
		zf.setPixelSize(13);
		zf.setWeight(QFont::Medium);
		p.setFont(zf);
		p.drawText(zoomLabelRect, Qt::AlignCenter, QString::number(_zoom, 'f', 2) + u"×"_q);
		drawPillBtn(_zoomInRect, u"+"_q);
		drawPillBtn(_speedRect, QString::number(_speed, 'g', 2) + u"×"_q);
		drawPillBtn(_closeRect, u"✕"_q);
	}

	void mousePressEvent(QMouseEvent *e) override {
		if (e->button() != Qt::LeftButton) {
			return;
		}
		const QPoint pos = e->pos();
		if (_playRect.contains(pos) || _circleRect.contains(pos)) {
			togglePlayPause();
		} else if (_zoomOutRect.contains(pos)) {
			setZoom(_zoom - 0.15);
		} else if (_zoomInRect.contains(pos)) {
			setZoom(_zoom + 0.15);
		} else if (_speedRect.contains(pos)) {
			cycleSpeed();
		} else if (_closeRect.contains(pos) || !_pillRect.contains(pos)) {
			close();
		}
	}

	void wheelEvent(QWheelEvent *e) override {
		const int delta = e->angleDelta().y();
		if (delta != 0) {
			setZoom(_zoom + (delta > 0 ? 0.12 : -0.12));
		}
		e->accept();
	}

	void keyPressEvent(QKeyEvent *e) override {
		if (e->key() == Qt::Key_Escape) {
			close();
		} else if (e->key() == Qt::Key_Space) {
			togglePlayPause();
		} else if (e->key() == Qt::Key_Plus || e->key() == Qt::Key_Equal) {
			setZoom(_zoom + 0.15);
		} else if (e->key() == Qt::Key_Minus) {
			setZoom(_zoom - 0.15);
		}
	}

private:
	void togglePlayPause() {
		if (!_instance.valid()) {
			return;
		}
		if (_instance.player().finished()) {
			::Media::Streaming::PlaybackOptions opts;
			opts.hwAllowed = Core::App().settings().hardwareAcceleratedVideo();
			opts.seekable = true;
			_instance.play(opts);
		} else if (_instance.paused()) {
			_instance.resume();
		} else {
			_instance.pause();
		}
		update();
	}

	void setZoom(double z) {
		_zoom = std::clamp(z, 1.0, 3.0);
		update();
	}

	void cycleSpeed() {
		if (_speed < 1.25) {
			_speed = 1.5;
		} else if (_speed < 1.75) {
			_speed = 2.0;
		} else {
			_speed = 1.0;
		}
		if (_instance.valid()) {
			_instance.setSpeed(_speed);
		}
		update();
	}

	not_null<DocumentData*> _document;
	::Media::Streaming::Instance _instance;
	double _zoom = 1.35;
	double _speed = 1.0;
	QRect _circleRect;
	QRect _pillRect;
	QRect _playRect;
	QRect _zoomOutRect;
	QRect _zoomInRect;
	QRect _speedRect;
	QRect _closeRect;
};

inline void ShowVideoCircleViewer(
		not_null<Window::SessionController*> controller,
		not_null<DocumentData*> document,
		FullMsgId itemId) {
	if (const auto parent = controller->widget()) {
		new VideoCircleViewer(static_cast<QWidget*>(parent.get()), document, itemId);
	}
}

} // namespace Ayu::Ui
