use std::sync::Arc;

#[cfg(feature = "image-processing")]
use super::compress_image;
use super::{get_content_type, validate_file_signature};
use ryframe_application::ports::files::{FileContentProcessor, ProcessedFileContent};

struct FileContentBridge;

#[async_trait::async_trait]
impl FileContentProcessor for FileContentBridge {
    async fn process(
        &self,
        original_name: String,
        data: Vec<u8>,
        compress: bool,
    ) -> ryframe_kernel::AppResult<ProcessedFileContent> {
        tokio::task::spawn_blocking(move || process_blocking(original_name, data, compress))
            .await
            .map_err(|error| {
                ryframe_kernel::AppError::Internal(format!("文件内容处理任务失败: {error}"))
            })?
    }
}

/// 构造应用上传内容检查与压缩端口。
pub fn file_content_processor() -> Arc<dyn FileContentProcessor> {
    Arc::new(FileContentBridge)
}

fn process_blocking(
    original_name: String,
    data: Vec<u8>,
    compress: bool,
) -> ryframe_kernel::AppResult<ProcessedFileContent> {
    validate_file_signature(&original_name, &data)?;
    let original_size = data.len();
    let (data, file_name) = if compress {
        compress_content(data, &original_name, original_size)?
    } else {
        (data, original_name.clone())
    };
    let content_type = get_content_type(&file_name);
    Ok(ProcessedFileContent {
        original_name,
        data,
        file_name,
        content_type,
    })
}

#[cfg(feature = "image-processing")]
fn compress_content(
    data: Vec<u8>,
    original_name: &str,
    original_size: usize,
) -> ryframe_kernel::AppResult<(Vec<u8>, String)> {
    match compress_image(&data, original_name) {
        Ok((compressed, compressed_name)) => {
            if compressed.len() < original_size {
                let saved_pct = (1.0 - compressed.len() as f64 / original_size as f64) * 100.0;
                tracing::info!(
                    original_size,
                    compressed_size = compressed.len(),
                    saved_pct,
                    "图片压缩完成"
                );
            }
            Ok((compressed, compressed_name))
        }
        Err(error) => {
            tracing::warn!(%error, "图片压缩失败，保留原始内容");
            Ok((data, original_name.to_owned()))
        }
    }
}

#[cfg(not(feature = "image-processing"))]
fn compress_content(
    _data: Vec<u8>,
    _original_name: &str,
    _original_size: usize,
) -> ryframe_kernel::AppResult<(Vec<u8>, String)> {
    Err(ryframe_kernel::AppError::CapabilityUnavailable(
        "当前进程未启用图片压缩能力".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ryframe_kernel::AppError;

    #[tokio::test]
    async fn preserves_valid_text_without_compression() {
        let processed = file_content_processor()
            .process("note.txt".into(), b"hello".to_vec(), false)
            .await
            .expect("合法文本应完成处理");

        assert_eq!(processed.original_name, "note.txt");
        assert_eq!(processed.file_name, "note.txt");
        assert_eq!(processed.data, b"hello");
        assert_eq!(processed.content_type, "text/plain");
    }

    #[tokio::test]
    async fn rejects_content_that_does_not_match_extension() {
        let result = file_content_processor()
            .process("image.png".into(), b"not-a-png".to_vec(), false)
            .await;

        assert!(matches!(result, Err(AppError::Validation(_))));
    }
}
