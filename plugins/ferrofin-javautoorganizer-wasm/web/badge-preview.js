var badgeLayout = /* badge-layout */ null;
var badgeAtlas = /* badge-fonts */ null;
var decodedBadgeFonts = new Map();
var badgeUploadAttempt = 0;

function enabledBadgeTypes() {
  return badgeTypes.filter(function (key) { return input('WatermarkBadge-' + key).checked; });
}

function readPreviewGlyphs(encoded) {
  if (!decodedBadgeFonts.has(encoded)) {
    var cell = badgeAtlas.cell;
    var stride = cell * cell + 2;
    var pixels;
    try {
      if (encoded.length <= 40000) pixels = Uint8Array.from(atob(encoded), function (byte) { return byte.charCodeAt(0); });
    } catch (error) {
      pixels = null;
    }
    if (!pixels || pixels.length !== badgeAtlas.glyphs.length * stride) return readPreviewGlyphs(badgeAtlas.presets.rounded);
    for (var index = 0; index < pixels.length; index += stride) {
      if (!pixels[index] || pixels[index] > cell || !pixels[index + 1] || pixels[index + 1] > cell) {
        return readPreviewGlyphs(badgeAtlas.presets.rounded);
      }
    }
    decodedBadgeFonts.set(encoded, pixels);
  }
  return decodedBadgeFonts.get(encoded);
}

function makePreviewGlyph(character, pixels, color) {
  var cell = badgeAtlas.cell;
  var offset = badgeAtlas.glyphs.indexOf(character) * (cell * cell + 2);
  var width = pixels[offset];
  var height = pixels[offset + 1];
  var canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  var context = canvas.getContext('2d');
  var glyph = context.createImageData(width, height);
  for (var row = 0; row < height; row++) {
    for (var column = 0; column < width; column++) {
      var index = (row * width + column) * 4;
      glyph.data.set(color.slice(0, 3), index);
      glyph.data[index + 3] = pixels[offset + 2 + row * cell + column];
    }
  }
  context.putImageData(glyph, 0, 0);
  return canvas;
}

function previewColor(color) {
  return 'rgba(' + color.slice(0, 3).join(',') + ',' + color[3] / 255 + ')';
}

function drawPreviewLabel(context, label, left, top, width, height, scale) {
  var glyphX = left + (width - label.width) / 2;
  label.glyphs.forEach(function (glyph) {
    var glyphY = top + (height + label.height) / 2 - glyph.height * scale;
    context.drawImage(glyph, glyphX, glyphY, glyph.width * scale, glyph.height * scale);
    glyphX += (glyph.width + 2) * scale;
  });
}

function drawPreviewBox(context, left, top, width, height, radius, fill, border, borderWidth) {
  radius = Math.min(radius, width / 2, height / 2);
  context.beginPath();
  context.moveTo(left + radius, top);
  context.lineTo(left + width - radius, top);
  context.quadraticCurveTo(left + width, top, left + width, top + radius);
  context.lineTo(left + width, top + height - radius);
  context.quadraticCurveTo(left + width, top + height, left + width - radius, top + height);
  context.lineTo(left + radius, top + height);
  context.quadraticCurveTo(left, top + height, left, top + height - radius);
  context.lineTo(left, top + radius);
  context.quadraticCurveTo(left, top, left + radius, top);
  context.closePath();
  context.fillStyle = previewColor(fill);
  context.fill();
  if (borderWidth) {
    context.save();
    context.clip();
    context.strokeStyle = previewColor(border);
    context.lineWidth = borderWidth * 2;
    context.stroke();
    context.restore();
  }
}

function previewRibbonOverlay(labels, style, position) {
  var width = 264;
  var height = Math.ceil(style.size * 1.55);
  var diagonal = Math.ceil((width + height) * Math.SQRT1_2);
  var step = (height + style.gap) * 1.15;
  var extent = Math.ceil(diagonal * 0.75 + step * (labels.length - 1));
  var overlay = document.createElement('canvas');
  overlay.width = overlay.height = extent;
  var context = overlay.getContext('2d');
  var right = position.endsWith('right');
  var bottom = position.startsWith('bottom');
  labels.forEach(function (label, index) {
    var offset = diagonal / 4 + index * step;
    var anchorX = position === 'center' ? extent / 2 : right ? extent - offset : offset;
    var anchorY = bottom ? extent - offset : offset;
    context.save();
    context.translate(anchorX, anchorY);
    context.rotate((right === bottom ? -1 : 1) * Math.PI / 4);
    context.translate(-width / 2, -height / 2);
    context.fillStyle = previewColor(label.color);
    context.fillRect(0, 0, width, height);
    context.fillStyle = 'rgba(255,255,255,0.63)';
    context.fillRect(0, 2, width, 2);
    context.fillRect(0, height - 4, width, 2);
    drawPreviewLabel(context, label, 0, 0, width, height, style.size / 28);
    context.restore();
  });
  return overlay;
}

function previewBadgeOverlay(badges, styleId, position, encoded) {
  var style = badgeLayout.styles[styleId];
  var palette = badgeLayout.colors[styleId] || badgeLayout.colors.classic;
  var white = [255, 255, 255, 255];
  var pixels = readPreviewGlyphs(encoded);
  var scale = style.size / 28;
  var labels = badges.map(function (badge) {
    var text = styleId === 'pill_row' && badge[0] === 'subtitle' ? '字幕' : badge[1];
    var glyphs = Array.from(text, function (character) {
      return makePreviewGlyph(character, pixels, styleId === 'gold' ? [250, 204, 21, 255] : white);
    });
    var width = (glyphs.reduce(function (sum, glyph) { return sum + glyph.width + 2; }, 0) - 2) * scale;
    var height = Math.max.apply(null, glyphs.map(function (glyph) { return glyph.height; })) * scale;
    return { glyphs: glyphs, width: width, height: height, color: palette[badge[0]],
      boxWidth: Math.ceil(width + 2 * style.padX), boxHeight: Math.ceil(height + 2 * style.padY) };
  });
  if (styleId === 'ribbon') return previewRibbonOverlay(labels, style, position);
  var horizontal = styleId === 'pill_row' || styleId === 'cute_glass';
  var right = position.endsWith('right');
  var bottom = position.startsWith('bottom');
  var gap = style.gap * (labels.length - 1);
  var widths = labels.map(function (label) { return label.boxWidth; });
  var heights = labels.map(function (label) { return label.boxHeight; });
  function sum(values) { return values.reduce(function (total, value) { return total + value; }, gap); }
  var width = horizontal ? sum(widths) : Math.max.apply(null, widths);
  var height = horizontal ? Math.max.apply(null, heights) : sum(heights);
  var overlay = document.createElement('canvas');
  overlay.width = width + 2;
  overlay.height = height + 3;
  var context = overlay.getContext('2d');
  var cursor = bottom && !horizontal ? height : 0;
  labels.forEach(function (label) {
    var left = horizontal ? cursor : right ? width - label.boxWidth : 0;
    var top = horizontal ? 0 : bottom ? cursor - label.boxHeight : cursor;
    var fill = styleId === 'gold' ? [20, 20, 24, 220] : styleId === 'glass' ? [15, 23, 42, 185] : label.color;
    var border = styleId === 'gold' ? [234, 179, 8, 245] : styleId === 'cute_glass' ? [255, 255, 255, 210] : label.color;
    drawPreviewBox(context, left + 2, top + 3, label.boxWidth, label.boxHeight, style.radius, [0, 0, 0, style.shadow]);
    drawPreviewBox(context, left, top, label.boxWidth, label.boxHeight, style.radius, fill, border, style.border);
    drawPreviewLabel(context, label, left, top, label.boxWidth, label.boxHeight, scale);
    cursor = horizontal ? cursor + label.boxWidth + style.gap : bottom ? top - style.gap : top + label.boxHeight + style.gap;
  });
  return overlay;
}

function paintBadgePreview(canvas, overlay, position, opacity, margin) {
  var context = canvas.getContext('2d');
  var gradient = context.createLinearGradient(0, 0, canvas.width, canvas.height);
  gradient.addColorStop(0, '#374766');
  gradient.addColorStop(1, '#151c28');
  context.fillStyle = gradient;
  context.fillRect(0, 0, canvas.width, canvas.height);
  if (!overlay) return;
  var shortEdge = Math.min(canvas.width, canvas.height);
  margin = Math.min(margin, Math.floor(shortEdge / 4));
  var maxWidth = Math.max(1, Math.min(Math.floor(canvas.width * 35 * 7 / 800), canvas.width - 2 * margin,
    Math.floor(overlay.width * shortEdge * 7 / 1728)));
  var maxHeight = Math.max(1, Math.min(Math.floor(canvas.height * 25 * 7 / 800), canvas.height - 2 * margin,
    Math.floor(overlay.height * shortEdge * 7 / 1728)));
  var scale = Math.min(maxWidth / overlay.width, maxHeight / overlay.height);
  var width = Math.min(maxWidth, Math.max(1, Math.round(overlay.width * scale)));
  var height = Math.min(maxHeight, Math.max(1, Math.round(overlay.height * scale)));
  var left = position === 'center' ? (canvas.width - width) / 2 : position.endsWith('right') ? canvas.width - width - margin : margin;
  var top = position === 'center' ? (canvas.height - height) / 2 : position.startsWith('bottom') ? canvas.height - height - margin : margin;
  context.globalAlpha = opacity;
  context.drawImage(overlay, left, top, width, height);
  context.globalAlpha = 1;
}

function updateBadgePreview() {
  var automatic = input('WatermarkMode').value === 'automatic';
  var preset = input('WatermarkFont').value;
  input('WatermarkAutomaticOptions').style.display = automatic ? '' : 'none';
  input('WatermarkTextOptions').style.display = automatic ? 'none' : '';
  input('WatermarkPreviewOptions').style.display = automatic ? '' : 'none';
  input('WatermarkUploadOptions').style.display = preset === 'custom' ? '' : 'none';
  input('WatermarkFontStatus').textContent = fontUploadError || (customGlyphs ? '自定义字体已载入。' : '请选择 .ttf、.otf 或浏览器支持的 .ttc 字体文件。');
  var poster = input('WatermarkPosterPreview');
  if (!automatic || !badgeAtlas || !poster.getContext) return;
  var position = input('WatermarkPosition').value;
  var samples = {
    model: [['subtitle', '中字'], ['cracked', input('WatermarkCrackModel').checked ? 'LTX' : '破解'], ['4k', '4K']],
    leak: [['leak', '流出'], ['8k', '8K']],
    uncensored: [['uncensored', '无码']]
  };
  var allowed = enabledBadgeTypes();
  var badges = (samples[input('WatermarkPreviewExample').value] || samples.model).filter(function (badge) {
    return allowed.includes(badge[0]);
  });
  var encoded = (preset === 'custom' ? customGlyphs : badgeAtlas.presets[preset]) || badgeAtlas.presets.rounded;
  var overlay = input('WatermarkEnabled').checked && badges.length
    ? previewBadgeOverlay(badges, input('WatermarkStyle').value, position, encoded) : null;
  var opacity = Number(input('WatermarkOpacity').value || defaults.WatermarkOpacity);
  var margin = Number(input('WatermarkMarginPixels').value || defaults.WatermarkMarginPixels);
  paintBadgePreview(poster, overlay, position, Math.min(1, Math.max(0, opacity)), Math.max(0, margin));
  paintBadgePreview(input('WatermarkThumbPreview'), input('WatermarkThumb').checked ? overlay : null,
    position, Math.min(1, Math.max(0, opacity)), Math.max(0, margin));
}

function captureBadgeGlyphs(face) {
  var canvas = document.createElement('canvas');
  canvas.width = canvas.height = 96;
  var context = canvas.getContext('2d', { willReadFrequently: true });
  context.font = '28px "' + face.family + '"';
  var cell = badgeAtlas.cell;
  var encoded = '';
  for (var character of badgeAtlas.glyphs) {
    context.clearRect(0, 0, 96, 96);
    context.fillText(character, 24, 56);
    var alpha = context.getImageData(0, 0, 96, 96).data;
    var left = 96, top = 96, right = 0, bottom = 0;
    for (var row = 0; row < 96; row++) {
      for (var column = 0; column < 96; column++) {
        if (!alpha[(row * 96 + column) * 4 + 3]) continue;
        left = Math.min(left, column); top = Math.min(top, row);
        right = Math.max(right, column + 1); bottom = Math.max(bottom, row + 1);
      }
    }
    var width = Math.min(cell, right - left);
    var height = Math.min(cell, bottom - top);
    if (width < 1 || height < 1) throw new Error('empty glyph');
    encoded += String.fromCharCode(width, height);
    for (var y = 0; y < cell; y++) {
      for (var x = 0; x < cell; x++) {
        encoded += String.fromCharCode(x < width && y < height ? alpha[((top + y) * 96 + left + x) * 4 + 3] : 0);
      }
    }
  }
  return btoa(encoded);
}

input('WatermarkUpload').addEventListener('change', function () {
  var file = this.files && this.files[0];
  if (!file) return;
  var attempt = ++badgeUploadAttempt;
  fontUpload = (async function () {
    var face;
    try {
      if (!/\.(ttf|otf|ttc)$/i.test(file.name) || file.size > 32 * 1024 * 1024) throw new Error('invalid font');
      face = new FontFace('JavautoBadgeFont' + attempt, await file.arrayBuffer());
      await face.load();
      document.fonts.add(face);
      var captured = captureBadgeGlyphs(face);
      if (attempt !== badgeUploadAttempt) return;
      decodedBadgeFonts.delete(customGlyphs);
      customGlyphs = captured;
      fontUploadError = '';
    } catch (error) {
      if (attempt !== badgeUploadAttempt) return;
      fontUploadError = '无法读取此字体。请使用浏览器支持的 TTF、OTF 或 TTC 文件（最大 32 MB）。';
    } finally {
      if (face) document.fonts.delete(face);
      if (attempt === badgeUploadAttempt) updateBadgePreview();
    }
  })();
});

scalarKeys.filter(function (key) {
  return key.startsWith('Watermark');
}).concat(badgeTypes.map(function (key) { return 'WatermarkBadge-' + key; }), ['WatermarkPreviewExample'])
  .forEach(function (key) { input(key).addEventListener('input', updateBadgePreview); });
