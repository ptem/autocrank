(function () {
  var form = document.getElementById("note-promote-form");
  var seedEl = document.getElementById("note-promote-seed");
  var lbl = document.getElementById("note-promote-label");
  var clr = document.getElementById("note-promote-clear");
  if (!form || !seedEl || !lbl) return;
  var editor = document.querySelector('.split-workspace textarea[name="raw_text"]');
  var defaultText = editor ? "Highlight text in editor to seed card body." : "Creates a new blank card in this thread.";
  lbl.textContent = defaultText;
  function setCaptured(text) {
    seedEl.value = text;
    if (text) {
      var lines = text.split(/\r?\n/).length;
      lbl.textContent = "Seeding " + lines + (lines === 1 ? " line" : " lines") + " (" + text.length + " chars)";
      lbl.title = text.slice(0, 240);
      if (clr) clr.hidden = false;
    } else {
      lbl.textContent = defaultText;
      lbl.title = "";
      if (clr) clr.hidden = true;
    }
  }
  if (editor) {
    function captureFromEditor() {
      var s = editor.selectionStart;
      var e = editor.selectionEnd;
      if (typeof s === "number" && typeof e === "number" && e > s) {
        var picked = editor.value.slice(s, e).trim();
        if (picked.length > 0) setCaptured(picked);
      }
    }
    editor.addEventListener("select", captureFromEditor);
    editor.addEventListener("mouseup", captureFromEditor);
    editor.addEventListener("keyup", captureFromEditor);
  }
  if (clr) {
    clr.addEventListener("click", function () { setCaptured(""); });
  }
})();
