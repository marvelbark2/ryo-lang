// Early streaming replacement - runs immediately during HTML parsing
(function () {
  'use strict';

  // Store pending replacements
  const pendingReplacements = new Map();

  // Observer to watch for placeholder and content nodes
  const observer = new MutationObserver((mutations) => {
    mutations.forEach((mutation) => {
      mutation.addedNodes.forEach((node) => {
        if (node.nodeType === Node.ELEMENT_NODE) {
          processNode(node);
        }
      });
    });
  });

  // Process a node to check if it's a placeholder or content
  function processNode(node) {
    console.log('Processing node:', node);
    // Check if it's a placeholder (ryo-d-*)
    const placeholderId = node.getAttribute?.('data-placeholder-id') ||
      (node.id && node.id.startsWith('ryo-d-') ? node.id : null);

    if (placeholderId && placeholderId.startsWith('ryo-d-')) {
      const contentId = placeholderId.replace('ryo-d-', 'ryo-content-');

      // Check if content already exists
      const content = document.getElementById(contentId);
      if (content) {
        replacePlaceholder(node, content);
      } else {
        // Store placeholder for later replacement
        pendingReplacements.set(contentId, node);
      }
    }

    // Check if it's content (ryo-content-*)
    const contentId = node.getAttribute?.('data-content-id') ||
      (node.id && node.id.startsWith('ryo-content-') ? node.id : null);

    if (contentId && contentId.startsWith('ryo-content-')) {
      const placeholder = pendingReplacements.get(contentId);
      if (placeholder) {
        replacePlaceholder(placeholder, node);
        pendingReplacements.delete(contentId);
      }
    }

    // Recursively check children
    if (node.children) {
      Array.from(node.children).forEach(processNode);
    }
  }

  // Replace placeholder with content
  function replacePlaceholder(placeholder, content) {
    // Clone content to avoid moving the original
    const contentClone = content.cloneNode(true);

    contentClone.style.display = ''; // Show the content (remove display:none)

    // Remove the id from clone to avoid duplicates
    contentClone.removeAttribute('id');

    // Replace placeholder
    if (placeholder.parentNode) {
      placeholder.parentNode.replaceChild(contentClone, placeholder);
    }

    // Delete the original content node to clean up
    content.remove();
  }

  // Start observing as early as possible
  observer.observe(document.documentElement || document.body || document, {
    childList: true,
    subtree: true
  });

  // Process any existing nodes
  if (document.body) {
    processNode(document.body);
  } else {
    // wait for body to be available
    window.addEventListener('DOMContentLoaded', () => {
      processNode(document.body);
    });
  }

  // Cleanup observer after page load
  window.addEventListener('load', () => {
    observer.disconnect();
  });
})();
